//! The Sync tab: copy the main character's settings to the other
//! characters, copy graphics between launcher settings profiles, and map
//! characters to their EVE accounts. The work is done by
//! `crate::eve_settings`; this is its state and view.
//!
//! Characters, accounts and profiles are three different things here: a
//! character's own settings (`core_char_`) are per character, keybinds
//! and general settings (`core_user_`) are per account and shared by the
//! account's characters, and each account runs with a launcher settings
//! profile (a folder with its own copy of both, and its own graphics).

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use iced::widget::{
    button, checkbox, column, pick_list, radio, row, text, text_input, Column, Space,
};
use iced::{Alignment, Element, Length};

use crate::config::Config;
use crate::eve_settings::accounts::Accounts;
use crate::eve_settings::detect::{self, Detected, Snapshot};
use crate::eve_settings::graphics::{self, GraphicsPlan, Line};
use crate::eve_settings::layout::{Layout, DEFAULT_PROFILE};
use crate::eve_settings::sync::{self, Applied, Base, Plan, Scan, What};

use super::ui::{accent, danger, ink, section_header, success, BOLD};
use super::{Message, Panel, CAPTION_SIZE};

/// How long Detect waits after the last client closed before looking at
/// what was saved, to let the last writes land.
const DETECT_SETTLE: Duration = Duration::from_secs(2);

/// How long sync after stop waits for every client to close. The daemon
/// sends SIGTERM to survivors after 10 s, so this is generous.
const STOP_TIMEOUT: Duration = Duration::from_secs(60);

const NOTHING_TO_COPY: &str = "Nothing to copy.";

#[derive(Debug, Clone)]
pub enum SyncMsg {
    Rescan,
    DirChanged(String),
    DirSubmit,
    DirReset,
    TargetToggled(String, bool),
    AllTargets(bool),
    WhatChanged(What),
    FullToggled(bool),
    FixTagsToggled(bool),
    Preview,
    Apply,
    Undo,
    ClientsPoll,
    StopClients,
    /// Nicotine asked every client to close (tray menu or this tab).
    ClientsStopping,
    AfterStopToggled(bool),
    GfxFrom(String),
    GfxTo(String),
    GfxPreview,
    GfxApply,
    GfxUndo,
    DetectStart,
    DetectCancel,
    DetectName(String),
    DetectSave,
    AccountName(u64, String),
    AccountProfile(u64, String),
    AccountRemove(u64),
    AccountAddCharacter(u64, String),
    CharacterUnassign(String),
    MapAccount(u64),
    ImportLegacy,
}

pub enum DetectState {
    Idle,
    /// Waiting for a client to start, with the save times from before.
    Waiting(Snapshot),
    Running(Snapshot),
    /// Every client closed at this instant; waiting for the last writes.
    Settling(Snapshot, Instant),
    Found(Detected),
    Failed(String),
}

/// Sync after Nicotine's "Stop EVE clients".
pub enum AutoSync {
    Idle,
    /// Clients asked to close at this instant; waiting for them all.
    Waiting(Instant),
    /// Every client closed at this instant; waiting for the last writes.
    Settling(Instant),
}

pub struct SyncTab {
    pub accounts: Accounts,
    /// Why the accounts file couldn't be read or written.
    accounts_error: Option<String>,
    /// `None` until the tab is first opened.
    scan: Option<Result<Scan, String>>,
    /// The settings-folder text input.
    dir_input: String,
    plan: Option<Result<Plan, String>>,
    /// The outcome of the last Apply / Undo.
    result: Option<Result<String, String>>,
    applied: Option<Applied>,
    gfx_from: Option<String>,
    gfx_to: Option<String>,
    gfx_plan: Option<Result<GraphicsPlan, String>>,
    gfx_result: Option<Result<String, String>>,
    gfx_applied: Option<Applied>,
    detect: DetectState,
    detect_name: String,
    detect_error: Option<String>,
    /// Running EVE clients, polled while the tab is open.
    clients: usize,
    auto: AutoSync,
}

impl SyncTab {
    pub fn new(config: &Config) -> Self {
        let (accounts, accounts_error) = match Accounts::load() {
            Ok(a) => (a, None),
            Err(e) => (Accounts::default(), Some(e)),
        };
        SyncTab {
            accounts,
            accounts_error,
            scan: None,
            dir_input: config
                .eve_settings_dir
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            plan: None,
            result: None,
            applied: None,
            gfx_from: None,
            gfx_to: None,
            gfx_plan: None,
            gfx_result: None,
            gfx_applied: None,
            detect: DetectState::Idle,
            detect_name: String::new(),
            detect_error: None,
            clients: 0,
            auto: AutoSync::Idle,
        }
    }

    /// Whether Detect is watching a session (and needs the client poll
    /// even while another tab is shown).
    pub fn detecting(&self) -> bool {
        matches!(
            self.detect,
            DetectState::Waiting(_) | DetectState::Running(_) | DetectState::Settling(..)
        )
    }

    /// Whether something needs the client poll even while another tab
    /// (or no window) is shown: Detect, or sync after stop.
    pub fn watching(&self) -> bool {
        self.detecting() || !matches!(self.auto, AutoSync::Idle)
    }

    fn scan(&self) -> Option<&Scan> {
        self.scan.as_ref()?.as_ref().ok()
    }

    fn layout(&self) -> Option<&Layout> {
        self.scan().map(|s| &s.layout)
    }

    pub fn rescan(&mut self, config: &Config) {
        self.scan = Some(Layout::discover(config.eve_settings_dir.as_deref()).map(Scan::new));
        self.plan = None;
        self.gfx_plan = None;
        self.poll_clients();
        let profiles = self.scan().map(|s| s.profiles.clone()).unwrap_or_default();
        let valid = |p: &Option<String>| p.as_ref().is_some_and(|p| profiles.contains(p));
        if !valid(&self.gfx_from) {
            let main_profile = main_of(config)
                .and_then(|m| self.accounts.of(m))
                .map(|a| a.profile_name().to_string());
            self.gfx_from = main_profile
                .filter(|p| profiles.contains(p))
                .or_else(|| profiles.first().cloned());
        }
        if !valid(&self.gfx_to) || self.gfx_to == self.gfx_from {
            self.gfx_to = profiles
                .iter()
                .find(|p| Some(*p) != self.gfx_from.as_ref())
                .cloned();
        }
    }

    fn poll_clients(&mut self) {
        self.clients = crate::eve_match::running_client_pids().len();
    }

    /// Save the accounts after an edit; plans made before are stale.
    fn accounts_changed(&mut self) {
        self.accounts_error = self.accounts.save().err();
        self.plan = None;
    }
}

/// The main character, if it is in the cycle list.
fn main_of(config: &Config) -> Option<&str> {
    let main = config.main_character.as_deref()?;
    config
        .characters
        .iter()
        .find(|c| c.eq_ignore_ascii_case(main))
        .map(String::as_str)
}

/// The cycle list without the main: the characters settings go to.
fn target_names(config: &Config) -> impl Iterator<Item = &String> {
    let main = main_of(config).map(str::to_lowercase);
    config
        .characters
        .iter()
        .filter(move |c| Some(c.to_lowercase()) != main)
}

fn build_plan(config: &Config, s: &SyncTab) -> Result<Plan, String> {
    let scan = match &s.scan {
        Some(Ok(scan)) => scan,
        Some(Err(e)) => return Err(e.clone()),
        None => return Err("not scanned yet".into()),
    };
    let main =
        main_of(config).ok_or("Tick \"main\" on a character in the Characters tab first.")?;
    let source = scan.id_of(main).ok_or_else(|| {
        format!("No settings for {main} yet (no game log names it); log in with it once.")
    })?;
    let targets: Vec<u64> = target_names(config)
        .filter(|n| !config.sync.skips(n))
        .filter_map(|n| scan.id_of(n))
        .collect();
    if targets.is_empty() {
        return Err("No character with settings is ticked.".into());
    }
    sync::plan(scan, &s.accounts, source, &targets, config.sync.options())
}

fn applied_summary(applied: &Applied) -> String {
    format!(
        "Done: {} file(s) replaced, {} created. Backup: {}",
        applied.restore.len(),
        applied.created.len(),
        applied.backup.display()
    )
}

pub(super) fn update(panel: &mut Panel, msg: SyncMsg) {
    let config = &mut panel.config;
    let s = &mut panel.sync;
    // Choices saved to config.toml.
    let mut saved = |s: &mut SyncTab| {
        s.plan = None;
        panel.last_change = Some(Instant::now());
    };
    match msg {
        SyncMsg::Rescan => s.rescan(config),
        SyncMsg::DirChanged(v) => s.dir_input = v,
        SyncMsg::DirSubmit => {
            let v = s.dir_input.trim();
            config.eve_settings_dir = (!v.is_empty()).then(|| PathBuf::from(v));
            saved(s);
            s.rescan(config);
        }
        SyncMsg::DirReset => {
            s.dir_input.clear();
            config.eve_settings_dir = None;
            saved(s);
            s.rescan(config);
        }
        SyncMsg::TargetToggled(name, on) => {
            config.sync.skip.retain(|n| !n.eq_ignore_ascii_case(&name));
            if !on {
                config.sync.skip.push(name);
            }
            saved(s);
        }
        SyncMsg::AllTargets(on) => {
            config.sync.skip = if on {
                Vec::new()
            } else {
                target_names(config).cloned().collect()
            };
            saved(s);
        }
        SyncMsg::WhatChanged(w) => {
            config.sync.what = w;
            saved(s);
        }
        SyncMsg::FullToggled(v) => {
            config.sync.full = v;
            saved(s);
        }
        SyncMsg::FixTagsToggled(v) => {
            config.sync.fix_tags = v;
            saved(s);
        }
        SyncMsg::AfterStopToggled(v) => {
            config.sync.after_stop = v;
            if !v {
                s.auto = AutoSync::Idle;
            }
            saved(s);
        }
        SyncMsg::ClientsStopping => arm_after_stop(config, s),
        SyncMsg::Preview => {
            s.result = None;
            s.plan = Some(build_plan(config, s));
        }
        SyncMsg::Apply => {
            let Some(Ok(plan)) = &s.plan else { return };
            match sync::apply(&plan.staged, &sync::backup_root()) {
                Ok(applied) => {
                    s.result = Some(Ok(applied_summary(&applied)));
                    s.applied = Some(applied);
                    s.rescan(config);
                }
                Err(e) => s.result = Some(Err(e)),
            }
        }
        SyncMsg::Undo => {
            let Some(applied) = &s.applied else { return };
            match sync::undo(applied) {
                Ok(()) => {
                    s.result = Some(Ok(format!(
                        "Undone: {} file(s) restored, {} removed.",
                        applied.restore.len(),
                        applied.created.len()
                    )));
                    s.applied = None;
                    s.rescan(config);
                }
                Err(e) => s.result = Some(Err(e)),
            }
        }
        SyncMsg::ClientsPoll => {
            s.poll_clients();
            step_detect(s);
            step_after_stop(config, s);
        }
        SyncMsg::StopClients => match crate::daemon::send_command("stop-clients") {
            Ok(()) => arm_after_stop(config, s),
            Err(e) => {
                s.result = Some(Err(format!(
                    "Couldn't ask the daemon to stop the clients: {e:#}"
                )))
            }
        },
        SyncMsg::GfxFrom(p) => {
            s.gfx_from = Some(p);
            s.gfx_plan = None;
        }
        SyncMsg::GfxTo(p) => {
            s.gfx_to = Some(p);
            s.gfx_plan = None;
        }
        SyncMsg::GfxPreview => {
            s.gfx_result = None;
            s.gfx_plan = Some(match (s.layout(), &s.gfx_from, &s.gfx_to) {
                (Some(layout), Some(from), Some(to)) => graphics::plan(layout, from, to),
                (None, ..) => Err("EVE settings not found.".into()),
                _ => Err("Pick two profiles.".into()),
            });
        }
        SyncMsg::GfxApply => {
            let Some(Ok(plan)) = &s.gfx_plan else { return };
            match sync::apply(&plan.staged, &sync::backup_root()) {
                Ok(applied) => {
                    s.gfx_result = Some(Ok(applied_summary(&applied)));
                    s.gfx_applied = Some(applied);
                    s.gfx_plan = None;
                }
                Err(e) => s.gfx_result = Some(Err(e)),
            }
        }
        SyncMsg::GfxUndo => {
            let Some(applied) = &s.gfx_applied else {
                return;
            };
            match sync::undo(applied) {
                Ok(()) => {
                    s.gfx_result = Some(Ok("Undone.".into()));
                    s.gfx_applied = None;
                    s.gfx_plan = None;
                }
                Err(e) => s.gfx_result = Some(Err(e)),
            }
        }
        SyncMsg::DetectStart => {
            s.detect_error = None;
            s.poll_clients();
            s.detect = match s.layout() {
                None => DetectState::Failed("EVE settings not found.".into()),
                Some(_) if s.clients > 0 => DetectState::Failed(
                    "Close every EVE client first, then start Detect again.".into(),
                ),
                Some(layout) => DetectState::Waiting(detect::snapshot(layout)),
            };
        }
        SyncMsg::DetectCancel => s.detect = DetectState::Idle,
        SyncMsg::DetectName(v) => s.detect_name = v,
        SyncMsg::DetectSave => {
            let DetectState::Found(d) = &s.detect else {
                return;
            };
            let names: Vec<String> = d.characters.iter().filter_map(|(_, n)| n.clone()).collect();
            match s
                .accounts
                .record(d.account, &s.detect_name, &d.profile, &names)
            {
                Ok(()) => {
                    s.detect = DetectState::Idle;
                    s.detect_name.clear();
                    s.accounts_changed();
                }
                Err(e) => s.detect_error = Some(e),
            }
        }
        SyncMsg::AccountName(id, name) => {
            if let Some(a) = s.accounts.list.iter_mut().find(|a| a.id == id) {
                a.name = name.trim_start().to_string();
            }
            let dup = s.accounts.list.iter().any(|a| {
                a.id != id
                    && !a.name.is_empty()
                    && s.accounts
                        .get(id)
                        .is_some_and(|me| me.name.eq_ignore_ascii_case(&a.name))
            });
            if dup {
                s.accounts_error = Some("Two accounts have the same name.".into());
                s.plan = None;
            } else {
                s.accounts_changed();
            }
        }
        SyncMsg::AccountProfile(id, p) => {
            s.accounts.set_profile(id, &p);
            s.accounts_changed();
        }
        SyncMsg::AccountRemove(id) => {
            s.accounts.remove(id);
            s.accounts_changed();
        }
        SyncMsg::AccountAddCharacter(id, c) => {
            s.accounts.assign(id, &c);
            s.accounts_changed();
        }
        SyncMsg::CharacterUnassign(c) => {
            s.accounts.unassign(&c);
            s.accounts_changed();
        }
        SyncMsg::MapAccount(id) => {
            s.accounts.add(id);
            // Its profile: where its file is.
            if let Some(scan) = s.scan() {
                if let Some((_, f)) = scan.user_files.iter().find(|(a, _)| *a == id) {
                    let profile = scan
                        .layout
                        .profile_of(f.parent().unwrap_or(&scan.layout.root));
                    s.accounts.set_profile(id, &profile);
                }
            }
            s.accounts_changed();
        }
        SyncMsg::ImportLegacy => {
            let imported = Accounts::legacy_path()
                .ok_or_else(|| "no eve-copy-settings accounts file".to_string())
                .and_then(|p| std::fs::read_to_string(&p).map_err(|e| e.to_string()))
                .and_then(|t| Accounts::parse_legacy(&t));
            match imported {
                Ok(a) => {
                    s.accounts.import(a);
                    s.accounts_changed();
                }
                Err(e) => s.accounts_error = Some(format!("Import failed: {e}")),
            }
        }
    }
}

/// Start watching for every client to close, if sync after stop is on.
/// Not during Detect, which needs that session for itself.
fn arm_after_stop(config: &Config, s: &mut SyncTab) {
    if config.sync.after_stop && !s.detecting() {
        s.auto = AutoSync::Waiting(Instant::now());
    }
}

fn step_after_stop(config: &Config, s: &mut SyncTab) {
    let clients = s.clients;
    s.auto = match s.auto {
        AutoSync::Idle => AutoSync::Idle,
        AutoSync::Waiting(_) if clients == 0 => AutoSync::Settling(Instant::now()),
        AutoSync::Waiting(at) if at.elapsed() >= STOP_TIMEOUT => {
            finish_after_stop(
                s,
                Err(format!(
                    "{clients} EVE client(s) still running a minute after Stop EVE clients."
                )),
            );
            AutoSync::Idle
        }
        AutoSync::Waiting(at) => AutoSync::Waiting(at),
        AutoSync::Settling(_) if clients > 0 => {
            finish_after_stop(s, Err("An EVE client started again.".into()));
            AutoSync::Idle
        }
        AutoSync::Settling(at) if at.elapsed() >= DETECT_SETTLE => {
            s.rescan(config);
            let result = build_plan(config, s).and_then(|plan| {
                if plan.is_empty() {
                    return Ok(NOTHING_TO_COPY.to_string());
                }
                let applied = sync::apply(&plan.staged, &sync::backup_root())?;
                let summary = applied_summary(&applied);
                s.applied = Some(applied);
                Ok(summary)
            });
            if result.is_ok() {
                s.rescan(config);
            }
            finish_after_stop(s, result);
            AutoSync::Idle
        }
        AutoSync::Settling(at) => AutoSync::Settling(at),
    };
}

/// Show what sync after stop did here, in the log, and as a desktop
/// notification (Linux, best effort: the panel may be closed to the tray).
fn finish_after_stop(s: &mut SyncTab, result: Result<String, String>) {
    match &result {
        Ok(m) => println!("Sync after stop: {m}"),
        Err(e) => eprintln!("Sync after stop failed: {e}"),
    }
    #[cfg(unix)]
    {
        // The notification stays short; the details (backup folder) are in
        // the Sync tab and the log.
        let body = match &result {
            Ok(m) if m == NOTHING_TO_COPY => "Nothing to sync.".to_string(),
            Ok(_) => "EVE settings have been synced.".to_string(),
            Err(e) => format!("EVE settings were not synced: {e}"),
        };
        // The icon the package installs (hicolor `nicotine`), and the
        // desktop entry, so notification daemons show it as Nicotine's.
        let mut cmd = std::process::Command::new("notify-send");
        cmd.args([
            "--app-name=Nicotine",
            "--icon=nicotine",
            "--hint=string:desktop-entry:nicotine",
            "Nicotine",
            &body,
        ]);
        std::thread::spawn(move || {
            let _ = cmd.status();
        });
    }
    s.result = Some(
        result
            .map(|m| format!("Sync after stop: {m}"))
            .map_err(|e| format!("Sync after stop: {e}")),
    );
}

fn step_detect(s: &mut SyncTab) {
    let clients = s.clients;
    let state = std::mem::replace(&mut s.detect, DetectState::Idle);
    s.detect = match state {
        DetectState::Waiting(snap) if clients > 0 => DetectState::Running(snap),
        DetectState::Running(snap) if clients == 0 => DetectState::Settling(snap, Instant::now()),
        DetectState::Settling(snap, _) if clients > 0 => DetectState::Running(snap),
        DetectState::Settling(snap, at) if at.elapsed() >= DETECT_SETTLE => {
            match s.layout().map(|l| detect::changed(l, &snap)) {
                Some(Ok(d)) => {
                    s.detect_name = s
                        .accounts
                        .get(d.account)
                        .map(|a| a.name.clone())
                        .unwrap_or_default();
                    DetectState::Found(d)
                }
                Some(Err(e)) => DetectState::Failed(e),
                None => DetectState::Failed("EVE settings not found.".into()),
            }
        }
        other => other,
    };
}

// ---- View ----

fn note<'a>(s: impl Into<String>) -> Element<'a, Message> {
    text(s.into()).size(CAPTION_SIZE).color(ink()).into()
}

fn dim<'a>(s: impl Into<String>) -> Element<'a, Message> {
    text(s.into())
        .size(CAPTION_SIZE)
        .color(iced::Color { a: 0.65, ..ink() })
        .into()
}

fn bad<'a>(s: impl Into<String>) -> Element<'a, Message> {
    text(s.into()).size(CAPTION_SIZE).color(danger()).into()
}

fn good<'a>(s: impl Into<String>) -> Element<'a, Message> {
    text(s.into()).size(CAPTION_SIZE).color(success()).into()
}

fn msg(m: SyncMsg) -> Message {
    Message::Sync(m)
}

fn label<'a>(s: &'a str) -> Element<'a, Message> {
    text(s).width(Length::Fixed(70.0)).into()
}

/// Targets under one heading: (sort key: profile order, account ID),
/// heading, rows.
type TargetGroup<'a> = ((usize, u64), String, Vec<Element<'a, Message>>);

pub(super) fn view(panel: &Panel) -> Element<'_, Message> {
    column![
        copy_section(panel),
        graphics_section(panel),
        accounts_section(panel),
    ]
    .spacing(20)
    .into()
}

/// The Apply button, disabled while a client runs (with a way to close
/// them), or while there is nothing to apply.
fn apply_row<'a>(s: &SyncTab, ready: bool, apply: SyncMsg) -> Element<'a, Message> {
    let can = ready && s.clients == 0;
    let mut r = row![button(text("Apply")).on_press_maybe(can.then(|| msg(apply)))]
        .spacing(8)
        .align_y(Alignment::Center);
    if s.clients > 0 {
        r = r
            .push(bad(format!(
                "Close all EVE clients to apply ({} running).",
                s.clients
            )))
            .push(button(text("Stop EVE clients")).on_press(msg(SyncMsg::StopClients)));
    }
    r.into()
}

fn result_row<'a>(
    result: &Option<Result<String, String>>,
    undo: Option<SyncMsg>,
    clients: usize,
) -> Option<Element<'a, Message>> {
    let r = result.as_ref()?;
    let line = match r {
        Ok(m) => good(m.clone()),
        Err(e) => bad(e.clone()),
    };
    let mut r = row![line].spacing(8).align_y(Alignment::Center);
    if let Some(u) = undo {
        // Undo writes too: not while a client runs.
        r = r.push(button(text("Undo")).on_press_maybe((clients == 0).then(|| msg(u))));
    }
    Some(r.into())
}

fn copy_section(panel: &Panel) -> Element<'_, Message> {
    let s = &panel.sync;
    let config = &panel.config;
    let mut col: Column<'_, Message> = column![
        section_header("Copy Settings"),
        super::ui::caption(
            "Copies the main character's settings to the others. Character settings \
             (windows, overview, UI layout) go to each character; account settings \
             (keybinds, general settings, overview presets) go to each account. Each \
             account's files live in its launcher settings profile."
        ),
    ]
    .spacing(8);

    // Settings folder.
    let found = match &s.scan {
        Some(Ok(scan)) => dim(format!(
            "Found {} · logs {}",
            scan.layout.root.display(),
            scan.layout.logs.display()
        )),
        Some(Err(e)) => bad(e.clone()),
        None => dim("Not scanned yet."),
    };
    col = col.push(
        row![
            text("Folder").width(Length::Fixed(70.0)),
            text_input("found automatically", &s.dir_input)
                .on_input(|v| msg(SyncMsg::DirChanged(v)))
                .on_submit(msg(SyncMsg::DirSubmit))
                .width(Length::Fill),
            button(text("Auto")).on_press_maybe(
                config
                    .eve_settings_dir
                    .is_some()
                    .then(|| msg(SyncMsg::DirReset))
            ),
            button(text("Rescan")).on_press(msg(SyncMsg::Rescan)),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    );
    col = col.push(found);

    let Some(scan) = s.scan() else {
        return col.into();
    };

    // From.
    let main = main_of(config);
    let from: Element<'_, Message> = match main {
        None => bad("No main: tick \"main\" on a character in the Characters tab."),
        Some(m) => {
            let acct = match s.accounts.of(m) {
                Some(a) => format!("account {} · profile {}", a.label(), a.profile_name()),
                None => "account unknown (map it under Accounts below)".into(),
            };
            let missing = scan.id_of(m).is_none().then_some(" · no settings yet");
            row![
                text(m.to_string()).font(BOLD),
                dim(format!("{acct}{}", missing.unwrap_or(""))),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
        }
    };
    col = col.push(
        row![label("From"), from]
            .spacing(6)
            .align_y(Alignment::Center),
    );

    // To: grouped by profile, then account.
    col = col.push(
        row![
            label("To"),
            button(text("All")).on_press(msg(SyncMsg::AllTargets(true))),
            button(text("None")).on_press(msg(SyncMsg::AllTargets(false))),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    );
    let main_account = main.and_then(|m| s.accounts.of(m)).map(|a| a.id);
    let mut groups: Vec<TargetGroup<'_>> = Vec::new();
    for name in target_names(config) {
        let account = s.accounts.of(name);
        let profile = account.map(|a| a.profile_name()).unwrap_or(DEFAULT_PROFILE);
        let order = scan
            .profiles
            .iter()
            .position(|p| p.eq_ignore_ascii_case(profile))
            .unwrap_or(usize::MAX - 1);
        let key = match account {
            Some(a) => (order, a.id),
            None => (usize::MAX, u64::MAX),
        };
        let header = match account {
            Some(a) => {
                let shared = (Some(a.id) == main_account).then_some(" · the main's account");
                format!(
                    "Profile {profile} · account {} ({}){}",
                    a.label(),
                    a.id,
                    shared.unwrap_or("")
                )
            }
            None => "No account mapped".into(),
        };
        let id = scan.id_of(name);
        let ticked = id.is_some() && !config.sync.skips(name);
        let status = if id.is_none() {
            "no settings yet: log in with it once"
        } else if account.is_none() {
            "character settings only (account unknown)"
        } else if Some(account.unwrap().id) == main_account {
            "account settings shared with the main"
        } else {
            ""
        };
        let n = name.clone();
        let mut cb = checkbox(ticked).label(name.clone());
        if id.is_some() {
            cb = cb.on_toggle(move |v| msg(SyncMsg::TargetToggled(n.clone(), v)));
        }
        let line: Element<'_, Message> = row![
            Space::new().width(Length::Fixed(20.0)),
            cb.width(Length::Fixed(200.0)),
            dim(status),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .into();
        match groups.iter_mut().find(|(k, ..)| *k == key) {
            Some((_, _, rows)) => rows.push(line),
            None => groups.push((key, header, vec![line])),
        }
    }
    groups.sort_by_key(|(k, ..)| *k);
    if groups.is_empty() {
        col = col.push(note(
            "No other character in the cycle list (Characters tab).",
        ));
    }
    for (_, header, rows) in groups {
        col = col.push(row![
            Space::new().width(Length::Fixed(8.0)),
            text(header).size(CAPTION_SIZE).color(accent())
        ]);
        for r in rows {
            col = col.push(r);
        }
    }

    // What.
    let what = config.sync.what;
    col = col.push(
        row![
            label("What"),
            radio("Both", What::Both, Some(what), |w| msg(
                SyncMsg::WhatChanged(w)
            )),
            radio("Character only", What::CharOnly, Some(what), |w| msg(
                SyncMsg::WhatChanged(w)
            )),
            radio("Account only", What::UserOnly, Some(what), |w| msg(
                SyncMsg::WhatChanged(w)
            )),
        ]
        .spacing(14)
        .align_y(Alignment::Center),
    );
    col = col.push(
        checkbox(config.sync.full)
            .label(
                "Copy everything: also ship HUD module positions, weapon groups, drone groups \
                 and module auto-repeat (normally each character keeps its own)",
            )
            .on_toggle(|v| msg(SyncMsg::FullToggled(v))),
    );
    col = col.push(
        checkbox(config.sync.fix_tags)
            .label(
                "First fix overview filter names saved with escaped tags (\"<color=…>\" shown \
                 as text) in the main's own files",
            )
            .on_toggle(|v| msg(SyncMsg::FixTagsToggled(v))),
    );
    col = col.push(
        checkbox(config.sync.after_stop)
            .label(
                "Sync after Stop EVE clients: once every client has closed (tray menu or \
                 the button here), copy with these choices, without a preview",
            )
            .on_toggle(|v| msg(SyncMsg::AfterStopToggled(v))),
    );
    match s.auto {
        AutoSync::Idle => {}
        AutoSync::Waiting(_) => {
            col = col.push(note("Waiting for every EVE client to close, then syncing…"))
        }
        AutoSync::Settling(_) => col = col.push(note("Clients closed. Syncing…")),
    }

    col = col.push(button(text("Preview")).on_press(msg(SyncMsg::Preview)));

    // The plan.
    let mut ready = false;
    match &s.plan {
        None => {}
        Some(Err(e)) => col = col.push(bad(e.clone())),
        Some(Ok(plan)) => {
            ready = !plan.is_empty();
            col = col.push(plan_view(scan, plan));
        }
    }
    col = col.push(apply_row(s, ready, SyncMsg::Apply));
    if let Some(r) = result_row(
        &s.result,
        s.applied.is_some().then_some(SyncMsg::Undo),
        s.clients,
    ) {
        col = col.push(r);
    }
    col.into()
}

fn plan_view<'a>(scan: &Scan, plan: &Plan) -> Element<'a, Message> {
    let layout = &scan.layout;
    let mut col = Column::new().spacing(2);
    for fix in &plan.fixes {
        col = col.push(note(format!(
            "Fix {} ({}):",
            layout.show(&fix.file),
            plan.source
        )));
        for c in &fix.changes {
            col = col.push(dim(format!("    {c}")));
        }
    }
    if plan.nothing_to_fix {
        col = col.push(dim(format!(
            "Nothing to fix in {}'s settings.",
            plan.source
        )));
    }
    if !plan.copies.is_empty() {
        let fixed = if plan.fixes.is_empty() {
            ""
        } else {
            " (fixed)"
        };
        col = col.push(note(format!("From {}{fixed}:", plan.source)));
        for c in &plan.copies {
            let extra = match c.base {
                Base::Target => "",
                Base::Default => ", new file, keeps its own from Default",
                Base::None => ", new file",
            };
            col = col.push(note(format!(
                "    {} → {}   ({}{extra})",
                layout.show(&c.source),
                layout.show(&c.target),
                c.label
            )));
        }
        if !plan.full {
            col = col.push(dim(
                "Each target keeps its own ship HUD module positions, weapon groups, drone \
                 groups and module auto-repeat.",
            ));
        }
    }
    for skip in &plan.skips {
        col = col.push(dim(format!("skip {skip}")));
    }
    if plan.is_empty() {
        col = col.push(note("Nothing to copy."));
    }
    col.into()
}

fn graphics_section(panel: &Panel) -> Element<'_, Message> {
    let s = &panel.sync;
    let mut col = column![
        section_header("Graphics Profiles"),
        super::ui::caption(
            "Copies the graphics settings (quality, resolution, window mode, UI scale: the \
             device section of core_public__.yaml) from one launcher settings profile to \
             another, e.g. full graphics for the main and a low-graphics profile for alts."
        ),
    ]
    .spacing(8);
    let Some(scan) = s.scan() else {
        return col.into();
    };
    if scan.profiles.len() < 2 {
        col = col.push(note(
            "Only the Default profile exists. Create another in the launcher to use this.",
        ));
        return col.into();
    }
    let profiles = scan.profiles.clone();
    col = col.push(
        row![
            label("From"),
            pick_list(profiles.clone(), s.gfx_from.clone(), |p| msg(
                SyncMsg::GfxFrom(p)
            )),
            text("to"),
            pick_list(profiles, s.gfx_to.clone(), |p| msg(SyncMsg::GfxTo(p))),
            button(text("Preview")).on_press(msg(SyncMsg::GfxPreview)),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    );
    let mut ready = false;
    match &s.gfx_plan {
        None => {}
        Some(Err(e)) => col = col.push(bad(e.clone())),
        Some(Ok(plan)) => {
            ready = !plan.is_empty();
            if plan.is_empty() {
                col = col.push(note("Already the same, nothing to copy."));
            } else {
                let mut diff = Column::new().spacing(0);
                if plan.new_file {
                    diff = diff.push(note(format!(
                        "{} has no settings file yet: it gets a copy of {}'s.",
                        plan.to, plan.from
                    )));
                }
                for line in &plan.diff {
                    diff = diff.push(match line {
                        Line::Same(l) => dim(format!("  {l}")),
                        Line::Removed(l) => bad(format!("- {l}")),
                        Line::Added(l) => good(format!("+ {l}")),
                    });
                }
                col = col.push(diff);
            }
        }
    }
    col = col.push(apply_row(s, ready, SyncMsg::GfxApply));
    if let Some(r) = result_row(
        &s.gfx_result,
        s.gfx_applied.is_some().then_some(SyncMsg::GfxUndo),
        s.clients,
    ) {
        col = col.push(r);
    }
    col.into()
}

fn accounts_section(panel: &Panel) -> Element<'_, Message> {
    let s = &panel.sync;
    let mut col = column![
        section_header("Accounts"),
        super::ui::caption(
            "Which account each character is on, and the launcher settings profile the \
             account runs with. EVE's files can't tell; Detect finds out from one client \
             session, or add characters by hand."
        ),
    ]
    .spacing(8);

    let profiles = s
        .scan()
        .map(|sc| sc.profiles.clone())
        .unwrap_or_else(|| vec![DEFAULT_PROFILE.to_string()]);
    // Characters not on any account yet: the cycle list and every
    // character with settings.
    let mut free: Vec<String> = Vec::new();
    let known = panel.config.characters.iter().cloned().chain(
        s.scan()
            .map(|sc| {
                sc.characters
                    .iter()
                    .filter_map(|id| sc.names.get(id).cloned())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default(),
    );
    for c in known {
        if s.accounts.of(&c).is_none() && !free.iter().any(|f| f.eq_ignore_ascii_case(&c)) {
            free.push(c);
        }
    }
    free.sort_by_key(|c| c.to_lowercase());

    for a in &s.accounts.list {
        let id = a.id;
        let mut opts = profiles.clone();
        if !opts
            .iter()
            .any(|p| p.eq_ignore_ascii_case(a.profile_name()))
        {
            opts.push(a.profile_name().to_string());
        }
        col = col.push(
            row![
                text(id.to_string()).width(Length::Fixed(100.0)),
                text_input("account name", &a.name)
                    .on_input(move |v| msg(SyncMsg::AccountName(id, v)))
                    .width(Length::Fixed(160.0)),
                text("profile"),
                pick_list(opts, Some(a.profile_name().to_string()), move |p| {
                    msg(SyncMsg::AccountProfile(id, p))
                }),
                button(text("✕")).on_press(msg(SyncMsg::AccountRemove(id))),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        );
        let mut chars = row![Space::new().width(Length::Fixed(20.0))]
            .spacing(6)
            .align_y(Alignment::Center);
        if a.characters.is_empty() {
            chars = chars.push(dim("no characters"));
        }
        for c in &a.characters {
            chars = chars.push(
                button(text(format!("{c}  ✕")).size(CAPTION_SIZE))
                    .on_press(msg(SyncMsg::CharacterUnassign(c.clone()))),
            );
        }
        if !free.is_empty() {
            chars = chars.push(
                pick_list(free.clone(), None::<String>, move |c| {
                    msg(SyncMsg::AccountAddCharacter(id, c))
                })
                .placeholder("add character")
                .text_size(CAPTION_SIZE),
            );
        }
        col = col.push(chars.wrap());
    }

    // Account files no account is listed for.
    if let Some(scan) = s.scan() {
        let mut seen = HashSet::new();
        for (id, file) in &scan.user_files {
            if s.accounts.get(*id).is_some() || !seen.insert(*id) {
                continue;
            }
            col = col.push(
                row![
                    dim(format!(
                        "Account {id} ({}) isn't mapped",
                        scan.layout.show(file)
                    )),
                    button(text("Add")).on_press(msg(SyncMsg::MapAccount(*id))),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
        }
    }

    let mut buttons = row![button(text("Detect account"))
        .on_press_maybe((!s.detecting()).then(|| msg(SyncMsg::DetectStart)))]
    .spacing(8);
    if Accounts::legacy_path().is_some() {
        buttons = buttons.push(
            button(text("Import eve-copy-settings accounts")).on_press(msg(SyncMsg::ImportLegacy)),
        );
    }
    col = col.push(buttons);
    col = col.push(detect_view(s));
    if let Some(e) = &s.accounts_error {
        col = col.push(bad(e.clone()));
    }
    col.into()
}

fn detect_view(s: &SyncTab) -> Element<'_, Message> {
    let cancel = || button(text("Cancel")).on_press(msg(SyncMsg::DetectCancel));
    match &s.detect {
        DetectState::Idle => Space::new().into(),
        DetectState::Waiting(_) => row![
            note("Start ONE client, log in the character(s) of one account, then quit the game. Waiting for a client to start…"),
            cancel(),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into(),
        DetectState::Running(_) => row![
            note("Client running. Quit the game when done; waiting for every client to close…"),
            cancel(),
        ]
        .spacing(8)
        .align_y(Alignment::Center)
        .into(),
        DetectState::Settling(..) => note("Client closed. Reading what it saved…"),
        DetectState::Failed(e) => row![bad(e.clone()), button(text("OK")).on_press(msg(SyncMsg::DetectCancel))]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
        DetectState::Found(d) => {
            let layout = s.layout();
            let show = |p: &std::path::Path| layout.map(|l| l.show(p)).unwrap_or_default();
            let mut col = column![
                note(format!("Account {} ({}), profile {}", d.account, show(&d.user_file), d.profile)),
            ]
            .spacing(4);
            if d.characters.is_empty() {
                col = col.push(dim("No character file was saved (no character logged in?)."));
            }
            for (id, name) in &d.characters {
                col = col.push(match name {
                    Some(n) => note(format!("    {n}")),
                    None => dim(format!("    unknown character {id} (no game log names it): left out")),
                });
            }
            col = col.push(
                row![
                    text_input("account name (e.g. your launcher login)", &s.detect_name)
                        .on_input(|v| msg(SyncMsg::DetectName(v)))
                        .on_submit(msg(SyncMsg::DetectSave))
                        .width(Length::Fixed(260.0)),
                    button(text("Save")).on_press(msg(SyncMsg::DetectSave)),
                    cancel(),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
            if let Some(e) = &s.detect_error {
                col = col.push(bad(e.clone()));
            }
            col.into()
        }
    }
}
