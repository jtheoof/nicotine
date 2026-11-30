//! The Threats tab. Its Local section: the Local threat scanner's switch, its region (set by
//! dragging a box over an EVE client, see `local_scan::picker`), and what
//! it sees in each client right now.

use iced::widget::{button, checkbox, column, row, text, Column};
use iced::{Alignment, Element, Length};

use crate::config::ScanRegion;
use crate::local_scan;

use super::ui::{caption, danger, ink, section_header, success};
use super::{Message, Panel, CAPTION_SIZE};

#[derive(Debug, Clone)]
pub enum ThreatsMsg {
    EnabledToggled(bool),
    PickRegion,
    PickApply,
    PickCancel,
    Picked(Option<ScanRegion>),
    Snapshot,
    /// Re-render: the clients' status changes on its own.
    Poll,
}

#[derive(Debug, Default)]
pub struct ThreatsTab {
    /// The picker is open.
    pub picking: bool,
    /// The last thing to report: Ok(info) or Err(problem).
    pub note: Option<Result<String, String>>,
}

fn msg(m: ThreatsMsg) -> Message {
    Message::Threats(m)
}

pub fn update(panel: &mut Panel, m: ThreatsMsg) {
    match m {
        ThreatsMsg::EnabledToggled(on) => {
            panel.config.local_scan.enabled = on;
            panel.touch();
        }
        ThreatsMsg::PickRegion => open_picker(panel),
        ThreatsMsg::PickApply => send(PickerAction::Apply),
        ThreatsMsg::PickCancel => send(PickerAction::Cancel),
        ThreatsMsg::Picked(region) => {
            panel.threats.picking = false;
            match region {
                Some(r) => {
                    panel.config.local_scan.region = Some(r);
                    panel.touch();
                    panel.threats.note = Some(Ok("Region saved.".into()));
                }
                None => panel.threats.note = None,
            }
        }
        ThreatsMsg::Snapshot => {
            panel.threats.note = Some(if local_scan::request_snapshot() {
                Ok(format!(
                    "Saving every client's next frame to {}",
                    local_scan::snapshot_dir().display()
                ))
            } else {
                Err("Nothing is captured: turn the scanner on (or set a region) first.".into())
            });
        }
        ThreatsMsg::Poll => {}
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
fn open_picker(panel: &mut Panel) {
    let Some(shared) = local_scan::shared() else {
        panel.threats.note = Some(Err("The scanner isn't running in this process.".into()));
        return;
    };
    let done = |region| {
        crate::panel_bridge::request(crate::panel_bridge::UiRequest::LocalRegionPicked(region));
    };
    match local_scan::picker::open(shared, panel.config.local_scan.region, done) {
        Ok(()) => {
            panel.threats.picking = true;
            panel.threats.note = None;
        }
        Err(e) => panel.threats.note = Some(Err(e)),
    }
}

#[cfg(not(unix))]
fn open_picker(panel: &mut Panel) {
    panel.threats.note = Some(Err("Not supported on this platform yet.".into()));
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

pub fn view(panel: &Panel) -> Element<'_, Message> {
    let config = &panel.config.local_scan;
    let tab = &panel.threats;

    let mut watch: Column<'_, Message> = column![
        section_header("Local Threats"),
        caption(
            "Watches the Local member list of every EVE client, even in the background, \
             and sends a \"Danger in local\" notification when a red, orange, yellow or teal \
             flag shows up (war, bad or terrible standing, criminal, suspect, low \
             security status, no standing, limited engagement): once per system, and \
             again when more arrive. Neutral standing is white and isn't counted: give \
             it a colour in the overview settings to count neutrals too."
        ),
        checkbox(config.enabled)
            .label("Watch Local for threats")
            .on_toggle(|on| msg(ThreatsMsg::EnabledToggled(on))),
    ]
    .spacing(8);

    // Region.
    let region_line = match &config.region {
        Some(r) => text(format!("Region: {}", describe(r))).color(ink()),
        None => {
            text("No region yet: set one over an EVE client's Local member list.").color(danger())
        }
    };
    watch = watch.push(region_line);
    let buttons = if tab.picking {
        row![
            button(text("Apply")).on_press(msg(ThreatsMsg::PickApply)),
            button(text("Cancel")).on_press(msg(ThreatsMsg::PickCancel)),
        ]
    } else {
        row![
            button(text(if config.region.is_some() {
                "Change region…"
            } else {
                "Set region…"
            }))
            .on_press(msg(ThreatsMsg::PickRegion)),
            button(text("Save snapshot")).on_press(msg(ThreatsMsg::Snapshot)),
        ]
    };
    watch = watch.push(buttons.spacing(8).align_y(Alignment::Center));
    if tab.picking {
        watch = watch.push(caption(
            "Drag the box over the standing flags of the Local member list (its title \
             strip or inside it moves it, its edges resize it). It outlines the flags it \
             counts. Every client is watched at the same place in its window.",
        ));
    }
    if let Some(n) = &tab.note {
        watch = watch.push(note(n));
    }

    // What each client sees.
    let mut clients: Column<'_, Message> = column![section_header("Clients")].spacing(6);
    let status = local_scan::shared().map(|s| s.status()).unwrap_or_default();
    let mut names: Vec<&String> = status.keys().collect();
    names.sort();
    if names.is_empty() {
        clients = clients.push(caption(if config.enabled || tab.picking {
            "No EVE client frames yet."
        } else {
            "Turn the scanner on to see what it finds in each client."
        }));
    }
    for name in names {
        let s = &status[name];
        let seen = match (s.last_shot.elapsed() < s.fresh_for, s.threats) {
            (false, _) => text("no frames (minimized?)").color(danger()),
            (true, None) => text("region outside the frame").color(danger()),
            (true, Some(0)) => text("clear").color(success()),
            (true, Some(n)) => text(local_scan::threats_label(n)).color(danger()),
        };
        clients = clients.push(
            row![
                text(name.clone()).width(Length::Fixed(200.0)),
                text(s.system.clone().unwrap_or_else(|| "?".into()))
                    .width(Length::Fixed(110.0))
                    .color(ink()),
                seen,
            ]
            .spacing(8),
        );
    }

    column![watch, clients].spacing(20).into()
}
