//! Cross-platform helpers for the preview-window managers
//! (`preview_x11.rs` on Linux, `preview_windows.rs` on Windows). Both
//! managers implement the same UX — drag to position, snap to dock,
//! click vs drag distinguished by pixel-distance threshold — so the
//! geometry pieces live here once.

use std::time::{Duration, Instant};

/// Axis-aligned rectangle in root/screen coordinates. `right` and
/// `bottom` are exclusive (right = left + width). Same shape as Win32
/// `RECT`; the Windows backend converts at the call boundary.
#[derive(Debug, Clone, Copy)]
pub struct DragRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Press/drag/release bookkeeping for a draggable preview. `active`
/// is true between mouse-down and mouse-up. `dragged` flips once
/// motion exceeds `DRAG_THRESHOLD_PX` — at release it distinguishes
/// "moved → persist new position" from "clicked → activate source
/// EVE client". `origin_screen` and `origin_window` are captured at
/// press time so the motion delta can drive both threshold detection
/// and position computation.
#[derive(Debug, Default, Clone, Copy)]
pub struct DragState {
    pub active: bool,
    pub dragged: bool,
    pub origin_screen: (i32, i32),
    pub origin_window: (i32, i32),
}

/// Pointer must move at least this many reference pixels between
/// press and release for the gesture to count as a drag. Below the
/// threshold the release activates the source EVE client; above it,
/// the new window position is persisted. Windows wraps this through
/// the DPI helper (`px(DRAG_THRESHOLD_PX)`); Linux uses it raw.
pub const DRAG_THRESHOLD_PX: i32 = 4;

/// Edges within this distance during a drag snap to the matching
/// edge of another preview window. Generous enough that docking
/// feels deliberate, tight enough that you can place freely between
/// docked previews. DPI-scaled on Windows; raw on Linux.
pub const SNAP_THRESHOLD_PX: i32 = 12;

/// Adjust a proposed (x, y) so the dragged window's edges snap to
/// nearby preview windows' edges when within `snap_threshold` pixels.
/// Each axis snaps independently so you can dock right-against-left
/// while also aligning tops. The first match per axis wins so densely
/// packed snap targets don't oscillate.
///
/// `snap_threshold` is a parameter rather than a constant because
/// Windows applies DPI scaling before calling.
pub fn snap_position(
    proposed_x: i32,
    proposed_y: i32,
    width: i32,
    height: i32,
    others: &[DragRect],
    snap_threshold: i32,
) -> (i32, i32) {
    let mut x = proposed_x;
    let mut y = proposed_y;
    let mut x_snapped = false;
    let mut y_snapped = false;
    let drag_right = proposed_x + width;
    let drag_bottom = proposed_y + height;
    let snap = snap_threshold;

    for other in others {
        // Edge-to-edge docking on the X axis (right of dragged ↔ left
        // of other, then left of dragged ↔ right of other).
        if !x_snapped && (drag_right - other.left).abs() <= snap {
            x = other.left - width;
            x_snapped = true;
        }
        if !x_snapped && (proposed_x - other.right).abs() <= snap {
            x = other.right;
            x_snapped = true;
        }
        // Same for the Y axis.
        if !y_snapped && (drag_bottom - other.top).abs() <= snap {
            y = other.top - height;
            y_snapped = true;
        }
        if !y_snapped && (proposed_y - other.bottom).abs() <= snap {
            y = other.bottom;
            y_snapped = true;
        }
        // Parallel-edge alignment so docked previews share a baseline.
        if !y_snapped && (proposed_y - other.top).abs() <= snap {
            y = other.top;
            y_snapped = true;
        }
        if !y_snapped && (drag_bottom - other.bottom).abs() <= snap {
            y = other.bottom - height;
            y_snapped = true;
        }
        if !x_snapped && (proposed_x - other.left).abs() <= snap {
            x = other.left;
            x_snapped = true;
        }
        if !x_snapped && (drag_right - other.right).abs() <= snap {
            x = other.right - width;
            x_snapped = true;
        }
    }

    (x, y)
}

/// Whether a preview window should be hidden right now, given the
/// "hide active client's preview" setting and whether this preview
/// mirrors the currently-active EVE client.
///
/// The cycle behavior the user sees falls straight out of this: when
/// they switch from client A to client B, A's `is_active` goes false
/// (its preview reappears) and B's goes true (its preview hides). Each
/// manager just re-evaluates this per preview whenever the active client
/// changes — there's no separate "show the one we cycled away from" path.
pub fn preview_should_hide(hide_active_setting: bool, is_active: bool) -> bool {
    hide_active_setting && is_active
}

/// How long focus must stay off EVE before "hide previews if no EVE
/// client is focused" hides them. A switch between two clients can pass
/// through a moment where neither is focused (Wayland reports each
/// window's activation separately, some X11 WMs clear
/// `_NET_ACTIVE_WINDOW` in between); hiding there would flash.
pub const FOCUS_HIDE_GRACE: Duration = Duration::from_millis(150);

/// Tracks how long focus has been away from EVE, for "hide previews if
/// no EVE client is focused".
///
/// Until the first focus report the previews stay hidden, and if that
/// report says focus is elsewhere they stay hidden without waiting out
/// the grace: it only covers switches, and at startup it would let the
/// previews flash up before they hide.
#[derive(Debug, Default)]
pub struct FocusGate {
    focus: Focus,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Focus {
    /// No focus report yet.
    #[default]
    Unknown,
    /// An EVE client (or the panel) has focus.
    Kept,
    /// Focus is elsewhere: since when, or `None` since the first report.
    Lost(Option<Instant>),
}

impl FocusGate {
    /// Record whether the focused window keeps the previews up (see
    /// [`focus_keeps_previews`]). Returns true when that just started
    /// (focus came back, or the first report found it on EVE), so the
    /// caller can show the previews without waiting a tick.
    pub fn update(&mut self, keeps: bool) -> bool {
        self.update_at(keeps, Instant::now())
    }

    fn update_at(&mut self, keeps: bool, now: Instant) -> bool {
        let was = self.focus;
        self.focus = match (was, keeps) {
            (_, true) => Focus::Kept,
            (Focus::Unknown, false) => Focus::Lost(None),
            (Focus::Kept, false) => Focus::Lost(Some(now)),
            (lost @ Focus::Lost(_), false) => lost,
        };
        keeps && was != Focus::Kept
    }

    /// Whether no focus report has come in yet.
    #[cfg_attr(unix, allow(dead_code))]
    pub fn is_unknown(&self) -> bool {
        self.focus == Focus::Unknown
    }

    /// Whether the previews should be hidden now, with the setting on.
    pub fn hides(&self, setting: bool) -> bool {
        self.hides_at(setting, Instant::now())
    }

    fn hides_at(&self, setting: bool, now: Instant) -> bool {
        setting
            && match self.focus {
                Focus::Unknown | Focus::Lost(None) => true,
                Focus::Kept => false,
                Focus::Lost(Some(t)) => now.duration_since(t) >= FOCUS_HIDE_GRACE,
            }
    }
}

/// Title of Nicotine's own settings panel window.
pub const PANEL_TITLE: &str = "Nicotine";

/// Whether a focused window with this title keeps the previews up under
/// "hide previews if no EVE client is focused": an EVE client, or
/// Nicotine's own panel, so preview settings can be tuned while it has
/// focus. `None` (nothing focused) doesn't. Windows asks the window's
/// process instead.
#[cfg_attr(not(unix), allow(dead_code))]
pub fn focus_keeps_previews(title: Option<&str>) -> bool {
    title.is_some_and(|t| t.starts_with("EVE - ") || t == PANEL_TITLE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_gate_hides_until_the_first_report() {
        let t0 = Instant::now();
        let mut gate = FocusGate::default();
        assert!(gate.is_unknown());
        assert!(gate.hides_at(true, t0), "nothing known yet");
        assert!(!gate.hides_at(false, t0), "setting off");
        // Focus elsewhere at startup: hidden at once, no grace.
        assert!(!gate.update_at(false, t0));
        assert!(!gate.is_unknown());
        assert!(gate.hides_at(true, t0));
        // EVE gets focus: shown, and the caller is told to show now.
        assert!(gate.update_at(true, t0));
        assert!(!gate.hides_at(true, t0));
    }

    #[test]
    fn focus_gate_shows_at_once_when_eve_is_focused_at_startup() {
        let t0 = Instant::now();
        let mut gate = FocusGate::default();
        assert!(gate.update_at(true, t0));
        assert!(!gate.hides_at(true, t0));
    }

    #[test]
    fn focus_gate_hides_only_after_the_grace() {
        let t0 = Instant::now();
        let mut gate = FocusGate::default();
        assert!(gate.update_at(true, t0));
        assert!(!gate.update_at(false, t0));
        assert!(!gate.hides_at(true, t0 + FOCUS_HIDE_GRACE / 2));
        assert!(gate.hides_at(true, t0 + FOCUS_HIDE_GRACE));
        assert!(!gate.hides_at(false, t0 + FOCUS_HIDE_GRACE), "setting off");
        // Staying unfocused keeps the original start time.
        assert!(!gate.update_at(false, t0 + FOCUS_HIDE_GRACE));
        assert!(gate.hides_at(true, t0 + FOCUS_HIDE_GRACE));
        // Focus back: shows again at once, and says so once.
        assert!(gate.update_at(true, t0 + FOCUS_HIDE_GRACE * 2));
        assert!(!gate.hides_at(true, t0 + FOCUS_HIDE_GRACE * 3));
        assert!(!gate.update_at(true, t0 + FOCUS_HIDE_GRACE * 3));
    }

    #[test]
    fn eve_clients_and_the_panel_keep_previews_up() {
        assert!(focus_keeps_previews(Some("EVE - Ryncke")));
        assert!(focus_keeps_previews(Some(PANEL_TITLE)));
        assert!(!focus_keeps_previews(Some("Nicotine — Mozilla Firefox")));
        assert!(!focus_keeps_previews(Some("EVE")));
        assert!(!focus_keeps_previews(Some("alacritty")));
        assert!(!focus_keeps_previews(None));
    }

    // Reference geometry used across the snap tests. The dragged window
    // is 100×100. With snap_threshold = 12 (the production value), edges
    // within 12px of a neighbor's edge should snap; edges 13px+ away
    // should not. `neighbor` sits far enough away that placing it at
    // various offsets exercises one snap condition at a time.
    const DRAG_W: i32 = 100;
    const DRAG_H: i32 = 100;
    const SNAP: i32 = 12;

    fn neighbor(left: i32, top: i32) -> DragRect {
        DragRect {
            left,
            top,
            right: left + 100,
            bottom: top + 100,
        }
    }

    #[test]
    fn no_others_returns_proposed_unchanged() {
        let (x, y) = snap_position(100, 100, DRAG_W, DRAG_H, &[], SNAP);
        assert_eq!((x, y), (100, 100));
    }

    #[test]
    fn empty_others_at_extreme_proposed_still_identity() {
        let (x, y) = snap_position(-50_000, 32_000, DRAG_W, DRAG_H, &[], SNAP);
        assert_eq!((x, y), (-50_000, 32_000));
    }

    #[test]
    fn no_snap_when_all_edges_beyond_threshold() {
        // Neighbor at (213, 213) — closest edge (left=213) is 13px from
        // drag's right edge (200). Past the inclusive threshold of 12.
        let others = [neighbor(213, 213)];
        let (x, y) = snap_position(100, 100, DRAG_W, DRAG_H, &others, SNAP);
        assert_eq!((x, y), (100, 100));
    }

    #[test]
    fn dock_drag_right_to_other_left() {
        // drag right (200) is 10px from other.left (210). Snaps so drag's
        // right edge equals other's left edge.
        let others = [neighbor(210, 100)];
        let (x, _) = snap_position(100, 100, DRAG_W, DRAG_H, &others, SNAP);
        assert_eq!(x, 110); // x + DRAG_W == other.left
    }

    #[test]
    fn dock_drag_left_to_other_right() {
        // drag left (100) is 10px from other.right (90). Snaps so drag's
        // left equals other's right.
        let others = [DragRect {
            left: -10,
            top: 100,
            right: 90,
            bottom: 200,
        }];
        let (x, _) = snap_position(100, 100, DRAG_W, DRAG_H, &others, SNAP);
        assert_eq!(x, 90);
    }

    #[test]
    fn dock_drag_bottom_to_other_top() {
        let others = [neighbor(100, 210)]; // other.top = 210, drag.bottom = 200
        let (_, y) = snap_position(100, 100, DRAG_W, DRAG_H, &others, SNAP);
        assert_eq!(y, 110); // y + DRAG_H == other.top
    }

    #[test]
    fn dock_drag_top_to_other_bottom() {
        let others = [DragRect {
            left: 100,
            top: -10,
            right: 200,
            bottom: 90,
        }];
        let (_, y) = snap_position(100, 100, DRAG_W, DRAG_H, &others, SNAP);
        assert_eq!(y, 90);
    }

    #[test]
    fn align_top_to_top() {
        // Y offset by 5 — within snap range but neither edge-to-edge
        // condition matches (other is far below drag's bottom and far
        // above drag's top). Top-alignment kicks in.
        let others = [neighbor(400, 105)];
        let (_, y) = snap_position(100, 100, DRAG_W, DRAG_H, &others, SNAP);
        assert_eq!(y, 105); // proposed_y snaps to other.top
    }

    #[test]
    fn align_bottom_to_bottom() {
        // drag.bottom = 200, other.bottom = 205. Difference 5 ≤ snap.
        // No edge-to-edge match (other is far away in X), so
        // bottom-alignment wins. New y = other.bottom - drag_height.
        let others = [DragRect {
            left: 400,
            top: 105,
            right: 500,
            bottom: 205,
        }];
        let (_, y) = snap_position(100, 100, DRAG_W, DRAG_H, &others, SNAP);
        assert_eq!(y, 105);
    }

    #[test]
    fn align_left_to_left() {
        // X offset of 5 with neighbor far below — only alignment paths
        // can match. proposed_x snaps to other.left.
        let others = [neighbor(105, 400)];
        let (x, _) = snap_position(100, 100, DRAG_W, DRAG_H, &others, SNAP);
        assert_eq!(x, 105);
    }

    #[test]
    fn align_right_to_right() {
        // drag.right = 200, other.right = 195. Difference 5 ≤ snap.
        let others = [DragRect {
            left: 95,
            top: 400,
            right: 195,
            bottom: 500,
        }];
        let (x, _) = snap_position(100, 100, DRAG_W, DRAG_H, &others, SNAP);
        assert_eq!(x, 95); // x = other.right - drag_width
    }

    #[test]
    fn x_and_y_snap_independently_in_one_call() {
        // Neighbor positioned to dock right-to-left on X AND align tops
        // on Y. Both axes should snap from the same neighbor.
        let others = [neighbor(210, 105)];
        let (x, y) = snap_position(100, 100, DRAG_W, DRAG_H, &others, SNAP);
        assert_eq!((x, y), (110, 105));
    }

    #[test]
    fn x_axis_inclusive_at_threshold() {
        // Distance == snap should still snap (the check is `<= snap`).
        // drag.right = 200, other.left = 212 → distance 12.
        let others = [neighbor(212, 100)];
        let (x, _) = snap_position(100, 100, DRAG_W, DRAG_H, &others, SNAP);
        assert_eq!(x, 112); // snapped: x + width = other.left
    }

    #[test]
    fn x_axis_no_snap_one_past_threshold() {
        // Distance == snap + 1 should not snap.
        let others = [neighbor(213, 100)];
        let (x, _) = snap_position(100, 100, DRAG_W, DRAG_H, &others, SNAP);
        assert_eq!(x, 100); // unchanged
    }

    #[test]
    fn first_x_match_wins_among_multiple_neighbors() {
        // Both neighbors are within snap range on X. A is processed
        // first and snaps the X axis; B should be ignored for X even
        // though its edge would also qualify. If first-match-wins
        // breaks, the test catches B's snap result (x=112) instead of
        // A's (x=110).
        let a = neighbor(210, 400); // far enough on Y to not snap Y
        let b = neighbor(212, 400);
        let (x, _) = snap_position(100, 100, DRAG_W, DRAG_H, &[a, b], SNAP);
        assert_eq!(x, 110);
    }

    #[test]
    fn first_y_match_wins_among_multiple_neighbors() {
        let a = neighbor(400, 210);
        let b = neighbor(400, 212);
        let (_, y) = snap_position(100, 100, DRAG_W, DRAG_H, &[a, b], SNAP);
        assert_eq!(y, 110);
    }

    #[test]
    fn x_snaps_from_first_other_y_from_second() {
        // First neighbor is positioned to only snap X; second is
        // positioned to only snap Y. Combined call should pick up
        // both snaps cumulatively.
        let x_only = neighbor(210, 400);
        let y_only = neighbor(400, 210);
        let (x, y) = snap_position(100, 100, DRAG_W, DRAG_H, &[x_only, y_only], SNAP);
        assert_eq!((x, y), (110, 110));
    }

    #[test]
    fn edge_to_edge_preferred_over_alignment_within_same_other() {
        // Geometry where BOTH y-axis snap rules would match from the
        // same neighbor; the loop body checks edge-to-edge first, so
        // it wins.
        //
        // drag (100, 105), 100×100 → drag.top = 105, drag.bottom = 205.
        // other.top = 200, other.bottom = 210.
        //   edge-to-edge bottom↔top: |205 - 200| = 5 ≤ snap → y = 200 - 100 = 100.
        //   alignment bottom↔bottom: |205 - 210| = 5 ≤ snap → y = 210 - 100 = 110.
        //   alignment top↔top: |105 - 200| = 95 → no.
        //   edge top↔bottom: |105 - 210| = 105 → no.
        // Outcome 100 (edge wins) is distinguishable from both
        // 105 (no snap) and 110 (alignment wins).
        let other = DragRect {
            left: 400, // far on X so X axis stays unchanged
            top: 200,
            right: 500,
            bottom: 210,
        };
        let (x, y) = snap_position(100, 105, DRAG_W, DRAG_H, &[other], SNAP);
        assert_eq!((x, y), (100, 100));
    }

    #[test]
    fn works_with_negative_coordinates() {
        // Secondary monitors on multi-display setups commonly map to
        // negative root coordinates. Snap should work the same regardless
        // of sign.
        let others = [DragRect {
            left: -90,
            top: -90,
            right: -10, // drag.left (-100) is 10px from this. Snap.
            bottom: 10,
        }];
        let (x, _) = snap_position(-100, -100, DRAG_W, DRAG_H, &others, SNAP);
        // drag.left (-100) vs other.right (-10): diff 90 → no edge dock.
        // drag.right (0) vs other.left (-90): diff 90 → no edge dock.
        // drag.left vs other.left (-90): diff 10 → alignment-left match.
        // Result: x = other.left = -90.
        assert_eq!(x, -90);
    }

    #[test]
    fn zero_snap_threshold_disables_all_snapping() {
        // With snap_threshold = 0, only exactly-coincident edges match
        // (diff.abs() <= 0 means diff == 0). The test uses a clearly
        // non-coincident neighbor; no snap should occur.
        let others = [neighbor(210, 100)];
        let (x, y) = snap_position(100, 100, DRAG_W, DRAG_H, &others, 0);
        assert_eq!((x, y), (100, 100));
    }

    #[test]
    fn preview_hidden_only_when_setting_on_and_active() {
        // Setting off: nothing is ever hidden, active or not.
        assert!(!preview_should_hide(false, false));
        assert!(!preview_should_hide(false, true));
        // Setting on: only the active client's preview hides.
        assert!(!preview_should_hide(true, false));
        assert!(preview_should_hide(true, true));
    }

    #[test]
    fn cycling_hides_new_active_and_reveals_previous() {
        // Two previews, A and B; the setting is on. Model the active
        // client by which `is_active` flag is set, then "cycle" by moving
        // the active flag from A to B and re-evaluating both — exactly
        // what the managers do on a focus change.
        let on = true;

        // A is the active client: A hidden, B visible.
        let (a_active, b_active) = (true, false);
        assert!(preview_should_hide(on, a_active));
        assert!(!preview_should_hide(on, b_active));

        // Cycle to B: A is no longer active (reappears), B now hides.
        let (a_active, b_active) = (false, true);
        assert!(!preview_should_hide(on, a_active));
        assert!(preview_should_hide(on, b_active));
    }
}
