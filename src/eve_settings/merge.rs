//! Copying settings from one file to another while keeping some of the
//! target's own ([`merge`]), and unescaping markup tags EVE escaped in
//! names saved in game ([`fix_tags`]). Ported from `eve-settings-merge`.

use super::marshal::{self, canon, Error, Key, Node};

/// Paths of settings to keep from the target: a group, then keys (shell
/// patterns), each level inside the previous one's value. They belong to
/// the character rather than to the UI layout: many hold item IDs of its
/// own ships, modules, drones and containers, so the source's don't apply
/// to it, and the rest are its piloting habits and what it is doing (the
/// first [`SCRIPT_KEEP`] are what `eve-settings-merge` keeps).
pub const KEEP: &[&[&str]] = &[
    // Account file (core_user)
    &["ui", "slotOrder"], // module positions in the ship HUD, per ship
    &["ui", "linkedWeapons_groupsDict"], // grouped weapons, per ship
    &["ui", "droneBlah2"], // drone groups of the drone window
    &["ui", "drones_favoriteGroupID_*"], // drone group per ship type
    // Character file (core_char)
    &["autorepeat"],                      // auto-repeat of each module
    &["autoreload"],                      // auto-reload of each module
    &["ui", "listgroups", "dronegroups"], // drone window: bay/space groups open or closed
    // Default orbit, keep-at-range and warp-to distances
    // (defaultTypeOrbitDist, defaultTypeKeepAtRangeDist,
    // defaultTypeWarpToDist), per ship type (0: any).
    &["ui", "defaultType*Dist"],
    // Ships and inventory
    &["unseenInventoryItems"],  // "new" markers, per cargo hold and hangar
    &["ui", "fittingInvCombo"], // fitting window inventory
    &["ui", "containerSortIconsBy_fittingInv_*"], // per ship
    &["ui", "invTreeViewEntryToggle_*"], // inventory tree: what's expanded
    &["ui", "invLastOpenContainerData_*"], // inventory: last open container
    // What the character is doing
    &["ui", "autopilot_waypoints"], // route
    &["ui", "fleetReconnect"],      // fleet to rejoin after a crash
    &["notifications", "lastSeenNotification*"],
    &["ui", "mail_lastnotification"],
    &["ui", "*_last_update"], // cached asset, contract, market, PLEX values
    &["ui", "*_requires_update"],
    &["ui", "assets_value"],
    &["ui", "contract_value"],
    &["ui", "market_value"],
    &["ui", "plex_value"],
    &["ui", "industry_*"], // job inputs, runs, outputs, paying account
    &["ui", "tracked_opportunities_*"], // agency: tracked sites and missions
    // My Contracts' Owner filter names the character (or its corp): another
    // character's name there makes the window refuse to list contracts.
    &["ui", "mycontracts_filter_owner"],
    // The selected tab of each window stack (intel channels, chat,
    // inventory: numbered) and of the main chat window, as a position and
    // a name. Tab order can differ between clients, so a copied position
    // can open another channel; each client keeps its own.
    &["tabgroups", "[0-9]*"],
    &["tabgroups", "ChatWindowStack*"],
];

/// How many of [`KEEP`]'s paths the Python `eve-settings-merge` keeps.
#[cfg(test)]
pub const SCRIPT_KEEP: usize = 7;

/// Shell-style match with `*`, `?` and `[...]` classes of characters and
/// ranges (all KEEP uses), case-sensitive.
fn glob(pattern: &str, s: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = s.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if let Some(next) = (pi < p.len() && p[pi] != '*')
            .then(|| one_char(&p, pi, t[ti]))
            .flatten()
        {
            pi = next;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// Whether the one-character pattern at `p[pi]` (a character, `?` or a
/// `[...]` class) matches `c`; the index after it if so.
fn one_char(p: &[char], pi: usize, c: char) -> Option<usize> {
    match p[pi] {
        '?' => Some(pi + 1),
        '[' => {
            let Some(len) = p[pi + 1..].iter().position(|&x| x == ']') else {
                return (c == '[').then_some(pi + 1);
            };
            let class = &p[pi + 1..pi + 1 + len];
            let mut i = 0;
            let mut hit = false;
            while i < class.len() {
                if i + 2 < class.len() && class[i + 1] == '-' {
                    hit |= (class[i]..=class[i + 2]).contains(&c);
                    i += 3;
                } else {
                    hit |= class[i] == c;
                    i += 1;
                }
            }
            hit.then_some(pi + len + 2)
        }
        x => (x == c).then_some(pi + 1),
    }
}

fn matches(node: &Node, pattern: &str) -> bool {
    node.key_str().is_some_and(|k| glob(pattern, k))
}

/// The dict in a setting: the node itself, or the value of a (time,
/// value) pair.
fn inner(node: &Node) -> Option<&Vec<(Node, Node)>> {
    match node {
        Node::Dict(items) => Some(items),
        Node::Seq { items, .. } if items.len() == 2 => match &items[1] {
            Node::Dict(d) => Some(d),
            _ => None,
        },
        _ => None,
    }
}

fn rewrap(node: &Node, d: Vec<(Node, Node)>) -> Node {
    match node {
        Node::Seq { op, items } => Node::Seq {
            op: *op,
            items: vec![items[0].clone(), Node::Dict(d)],
        },
        _ => Node::Dict(d),
    }
}

fn name_of(key: Option<&Key>) -> String {
    key.map(|k| k.to_string()).unwrap_or_else(|| "None".into())
}

/// `src` with the entries at `path` taken from `tgt`.
fn keep(
    src: &[(Node, Node)],
    tgt: Option<&Vec<(Node, Node)>>,
    path: &[&str],
    prefix: &[String],
    kept: &mut Vec<String>,
) -> Vec<(Node, Node)> {
    let (pattern, rest) = (path[0], &path[1..]);
    let empty = Vec::new();
    let tgt_items = tgt.unwrap_or(&empty);
    let mut items = Vec::with_capacity(src.len());
    for (k, v) in src {
        if !matches(k, pattern) {
            items.push((k.clone(), v.clone()));
            continue;
        }
        let tv = tgt_items
            .iter()
            .find(|(tk, _)| tk.key() == k.key())
            .map(|(_, tv)| tv);
        let mut name = prefix.to_vec();
        name.push(name_of(k.key()));
        if rest.is_empty() {
            if let Some(tv) = tv {
                items.push((k.clone(), tv.clone()));
            }
            kept.push(name.join("/"));
            continue;
        }
        let Some(sd) = inner(v) else {
            items.push((k.clone(), v.clone()));
            continue;
        };
        let td = tv.and_then(inner);
        items.push((k.clone(), rewrap(v, keep(sd, td, rest, &name, kept))));
    }
    if rest.is_empty() {
        for (k, v) in tgt_items {
            if matches(k, pattern) && !src.iter().any(|(sk, _)| sk.key() == k.key()) {
                items.push((k.clone(), v.clone()));
                let mut name = prefix.to_vec();
                name.push(name_of(k.key()));
                kept.push(name.join("/"));
            }
        }
    }
    items
}

/// The result of a merge: the new file, and the settings kept from the
/// target (`group/key/...`, each once).
pub struct Merged {
    pub data: Vec<u8>,
    /// Checked against the Python script's output by the parity test.
    #[cfg_attr(not(test), allow(dead_code))]
    pub kept: Vec<String>,
}

/// `src` with the settings in [`KEEP`] taken from `tgt` (or left out if
/// `tgt` has none).
pub fn merge(src: &[u8], tgt: &[u8]) -> Result<Merged, Error> {
    merge_keeping(src, tgt, KEEP)
}

/// [`merge`], keeping the settings in `keep` instead.
pub fn merge_keeping(src: &[u8], tgt: &[u8], keep: &[&[&str]]) -> Result<Merged, Error> {
    let (Node::Dict(mut items), Node::Dict(tgt)) = (marshal::load(src)?, marshal::load(tgt)?)
    else {
        return Err(Error("unexpected settings layout".into()));
    };
    let mut kept = Vec::new();
    for path in keep {
        items = self::keep(&items, Some(&tgt), path, &[], &mut kept);
    }
    let data = marshal::dump_checked(&Node::Dict(items), "merged")?;
    Ok(Merged {
        data,
        kept: dedup(kept),
    })
}

fn dedup(v: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    v.into_iter().filter(|s| seen.insert(s.clone())).collect()
}

/// `s` with escaped markup tags (`&lt;color=0xFF66CCFF&gt;`, `&lt;/b&gt;`)
/// unescaped, like the regex `&lt;(/?[A-Za-z]+(?:=[^&<>]*)?)&gt;` ->
/// `<\1>`.
fn unescape_tags(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        if let Some(end) = tag_at(b, i) {
            out.push('<');
            out.push_str(&s[i + 4..end - 4]);
            out.push('>');
            i = end;
            continue;
        }
        // Copy one whole character.
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// End of an escaped tag starting at `i`, if one does.
fn tag_at(b: &[u8], i: usize) -> Option<usize> {
    let mut j = i + 4;
    if !b[i..].starts_with(b"&lt;") {
        return None;
    }
    if b.get(j) == Some(&b'/') {
        j += 1;
    }
    let letters = j;
    while b.get(j).is_some_and(u8::is_ascii_alphabetic) {
        j += 1;
    }
    if j == letters {
        return None;
    }
    if b.get(j) == Some(&b'=') {
        j += 1;
        while b.get(j).is_some_and(|c| !matches!(c, b'&' | b'<' | b'>')) {
            j += 1;
        }
    }
    b[j..].starts_with(b"&gt;").then_some(j + 4)
}

/// A string node with its text replaced, in the same encoding; `None`
/// for a kind of string this can't rewrite.
fn restring(node: &Node, s: &str) -> Option<Node> {
    let op = node.op()?;
    let (payload, n) = match op {
        0x2E => (s.as_bytes().to_vec(), s.len()),
        0x12 => {
            let b: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let n = b.len() / 2;
            (b, n)
        }
        0x10 | 0x13 => {
            let b: Option<Vec<u8>> = s.chars().map(|c| u8::try_from(c as u32).ok()).collect();
            let b = b?;
            let n = b.len();
            (b, n)
        }
        _ => return None,
    };
    let mut bytes = vec![op];
    marshal::size(n, &mut bytes);
    bytes.extend(payload);
    Some(Node::Raw {
        bytes,
        key: Some(Key::Str(s.into())),
    })
}

/// `node` with escaped tags unescaped in every string; `None` if nothing
/// changed. Changes are described in `changes`.
fn fix(node: &Node, path: &[String], changes: &mut Vec<String>) -> Option<Node> {
    match node {
        Node::Raw { key, .. } => {
            let s = key.as_ref()?.as_str()?;
            if !s.contains("&lt;") {
                return None;
            }
            let t = unescape_tags(s);
            if t == s {
                return None;
            }
            let new = restring(node, &t)?;
            changes.push(format!("fixed     {}: {t}", path.join("/")));
            Some(new)
        }
        Node::Seq { op, items } => {
            let fixed: Vec<Option<Node>> = items.iter().map(|x| fix(x, path, changes)).collect();
            if fixed.iter().all(Option::is_none) {
                return None;
            }
            Some(Node::Seq {
                op: *op,
                items: merge_fixed(items, fixed),
            })
        }
        Node::Obj(a, b) => {
            let (fa, fb) = (fix(a, path, changes), fix(b, path, changes));
            if fa.is_none() && fb.is_none() {
                return None;
            }
            Some(Node::Obj(
                Box::new(fa.unwrap_or_else(|| (**a).clone())),
                Box::new(fb.unwrap_or_else(|| (**b).clone())),
            ))
        }
        Node::ObjEx {
            op,
            hdr,
            items,
            pairs,
        } => {
            let fh = fix(hdr, path, changes);
            let fi: Vec<Option<Node>> = items.iter().map(|x| fix(x, path, changes)).collect();
            let fp: Vec<(Option<Node>, Option<Node>)> = pairs
                .iter()
                .map(|(k, v)| (fix(k, path, changes), fix(v, path, changes)))
                .collect();
            if fh.is_none()
                && fi.iter().all(Option::is_none)
                && fp.iter().all(|(a, b)| a.is_none() && b.is_none())
            {
                return None;
            }
            Some(Node::ObjEx {
                op: *op,
                hdr: Box::new(fh.unwrap_or_else(|| (**hdr).clone())),
                items: merge_fixed(items, fi),
                pairs: pairs
                    .iter()
                    .zip(fp)
                    .map(|((k, v), (fk, fv))| {
                        (
                            fk.unwrap_or_else(|| k.clone()),
                            fv.unwrap_or_else(|| v.clone()),
                        )
                    })
                    .collect(),
            })
        }
        Node::Dict(items) => fix_dict(items, path, changes),
    }
}

fn merge_fixed(items: &[Node], fixed: Vec<Option<Node>>) -> Vec<Node> {
    items
        .iter()
        .zip(fixed)
        .map(|(x, f)| f.unwrap_or_else(|| x.clone()))
        .collect()
}

fn fix_dict(items: &[(Node, Node)], path: &[String], changes: &mut Vec<String>) -> Option<Node> {
    let mut fixed = Vec::with_capacity(items.len());
    let mut changed = false;
    for (k, v) in items {
        let nk = fix(k, path, changes);
        let nv = match k.key() {
            Some(name) => {
                let mut p = path.to_vec();
                p.push(name.to_string());
                fix(v, &p, changes)
            }
            None => fix(v, path, changes),
        };
        changed |= nk.is_some() || nv.is_some();
        let renamed = nk.is_some();
        fixed.push((
            nk.unwrap_or_else(|| k.clone()),
            nv.unwrap_or_else(|| v.clone()),
            renamed,
        ));
    }
    if !changed {
        return None;
    }
    // A fixed key equal to another key: the setting saved under the
    // escaped name is the newer one, meant to overwrite the other. It
    // takes the other's place, or is dropped if both hold the same.
    let mut out: Vec<(Node, Node, bool)> = Vec::with_capacity(fixed.len());
    let mut at: std::collections::HashMap<Key, usize> = std::collections::HashMap::new();
    for (nk, nv, renamed) in fixed {
        let name = nk.key().cloned();
        let Some(i) = name.as_ref().and_then(|n| at.get(n).copied()) else {
            if let Some(n) = name {
                at.insert(n, out.len());
            }
            out.push((nk, nv, renamed));
            continue;
        };
        let mut p = path.to_vec();
        p.push(name_of(name.as_ref()));
        let where_ = p.join("/");
        if canon(&out[i].1) == canon(&nv) {
            changes.push(format!(
                "dropped   {where_}: duplicate with the same settings"
            ));
        } else {
            changes.push(format!(
                "replaced  {where_}: by the newer one saved with escaped tags"
            ));
            if renamed {
                out[i].1 = nv;
                out[i].2 = true;
            }
        }
    }
    Some(Node::Dict(
        out.into_iter().map(|(k, v, _)| (k, v)).collect(),
    ))
}

/// The result of [`fix_tags`]: the fixed file, if anything was fixed, and
/// each change (once, in order).
pub struct Fixed {
    pub data: Option<Vec<u8>>,
    pub changes: Vec<String>,
}

/// Unescape the markup tags EVE escapes in names saved in game: an
/// overview filter saved as `<color=0xFF66CCFF>Ships</color>` is stored
/// as `&lt;color=0xFF66CCFF&gt;Ships&lt;/color&gt;` and shows its tags as
/// text. A fixed name that is already a key of the same dict (the filter
/// the save was meant to overwrite) replaces it, or is dropped if both
/// hold the same settings.
pub fn fix_tags(data: &[u8]) -> Result<Fixed, Error> {
    let root = marshal::load(data)?;
    if !matches!(root, Node::Dict(_)) {
        return Err(Error("unexpected settings layout".into()));
    }
    let mut changes = Vec::new();
    let data = match fix(&root, &[], &mut changes) {
        Some(new) => Some(marshal::dump_checked(&new, "fixed")?),
        None => None,
    };
    Ok(Fixed {
        data,
        changes: dedup(changes),
    })
}

#[cfg(test)]
mod tests {
    use super::super::marshal::test_util::*;
    use super::*;

    fn get<'a>(d: &'a Node, key: &str) -> Option<&'a Node> {
        let Node::Dict(items) = d else { return None };
        items
            .iter()
            .find(|(k, _)| k.key_str() == Some(key))
            .map(|(_, v)| v)
    }

    #[test]
    fn glob_matches_like_fnmatchcase() {
        assert!(glob(
            "drones_favoriteGroupID_*",
            "drones_favoriteGroupID_123"
        ));
        assert!(glob("drones_favoriteGroupID_*", "drones_favoriteGroupID_"));
        assert!(!glob(
            "drones_favoriteGroupID_*",
            "Drones_favoriteGroupID_1"
        ));
        assert!(glob("slotOrder", "slotOrder"));
        assert!(!glob("slotOrder", "slotOrders"));
        assert!(glob("a?c", "abc"));
        // Window stacks are numbered.
        assert!(glob("[0-9]*", "34"));
        assert!(glob("[0-9]*", "505_names"));
        assert!(!glob("[0-9]*", "overviewTabs"));
        assert!(!glob("[0-9]*", ""));
        assert!(glob("a[bc]d", "acd"));
        assert!(!glob("a[bc]d", "aed"));
    }

    #[test]
    fn keeps_the_targets_own_settings() {
        let src = dict(vec![
            (
                s("ui"),
                dict(vec![
                    (s("slotOrder"), setting(dict(vec![(i(1), i(100))]))),
                    (s("drones_favoriteGroupID_5"), setting(i(1))),
                    (
                        s("listgroups"),
                        setting(dict(vec![
                            (s("dronegroups"), dict(vec![(i(1), i(1))])),
                            (s("other"), i(7)),
                        ])),
                    ),
                    (s("theme"), setting(s("dark"))),
                ]),
            ),
            (s("autorepeat"), dict(vec![(i(11), i(1))])),
        ]);
        let tgt = dict(vec![
            (
                s("ui"),
                dict(vec![
                    (s("slotOrder"), setting(dict(vec![(i(2), i(200))]))),
                    (s("drones_favoriteGroupID_9"), setting(i(3))),
                    (
                        s("listgroups"),
                        setting(dict(vec![
                            (s("dronegroups"), dict(vec![(i(2), i(0))])),
                            (s("other"), i(8)),
                        ])),
                    ),
                    (s("theme"), setting(s("light"))),
                ]),
            ),
            (s("autorepeat"), dict(vec![(i(22), i(0))])),
        ]);
        let out = merge(&marshal::dump(&src), &marshal::dump(&tgt)).unwrap();
        let root = marshal::load(&out.data).unwrap();
        let ui = get(&root, "ui").unwrap();
        // Kept from the target.
        assert_eq!(
            get(ui, "slotOrder"),
            get(get(&tgt, "ui").unwrap(), "slotOrder")
        );
        assert!(get(ui, "drones_favoriteGroupID_5").is_none());
        assert!(get(ui, "drones_favoriteGroupID_9").is_some());
        assert_eq!(get(&root, "autorepeat"), get(&tgt, "autorepeat"));
        let Node::Seq { items, .. } = get(ui, "listgroups").unwrap() else {
            panic!()
        };
        assert_eq!(
            get(&items[1], "dronegroups"),
            Some(&dict(vec![(i(2), i(0))]))
        );
        // Copied from the source.
        assert_eq!(get(&items[1], "other"), Some(&i(7)));
        assert_eq!(get(ui, "theme"), Some(&setting(s("dark"))));
        assert!(out.kept.contains(&"ui/slotOrder".to_string()));
        assert!(out.kept.contains(&"ui/listgroups/dronegroups".to_string()));
    }

    #[test]
    fn keeps_the_targets_default_distances() {
        let dists = |orbit, keep| {
            dict(vec![(
                s("ui"),
                dict(vec![
                    (
                        s("defaultTypeOrbitDist"),
                        setting(dict(vec![(i(0), i(orbit))])),
                    ),
                    (
                        s("defaultTypeKeepAtRangeDist"),
                        setting(dict(vec![(i(0), i(keep))])),
                    ),
                    (
                        s("theme"),
                        setting(s(if orbit == 5000 { "dark" } else { "light" })),
                    ),
                ]),
            )])
        };
        let (src, tgt) = (dists(5000, 1000), dists(7500, 2500));
        let out = merge(&marshal::dump(&src), &marshal::dump(&tgt)).unwrap();
        let root = marshal::load(&out.data).unwrap();
        let (ui, tgt_ui) = (get(&root, "ui").unwrap(), get(&tgt, "ui").unwrap());
        for key in ["defaultTypeOrbitDist", "defaultTypeKeepAtRangeDist"] {
            assert_eq!(get(ui, key), get(tgt_ui, key), "{key}");
        }
        assert_eq!(get(ui, "theme"), Some(&setting(s("dark"))));
    }

    #[test]
    fn keeps_the_targets_inventory_and_activity() {
        let char_file = |n| {
            dict(vec![
                (
                    s("ui"),
                    dict(vec![
                        (s("autopilot_waypoints"), setting(i(n))),
                        (s("invTreeViewEntryToggle_StationShips"), setting(i(n))),
                        (s("industry_b:1135_a:1_runs"), setting(i(n))),
                        (s("market_value"), setting(i(n))),
                        (s("shipuialigntop"), setting(i(n))),
                    ]),
                ),
                (
                    s("notifications"),
                    dict(vec![(s("lastSeenNotificationId"), setting(i(n)))]),
                ),
                (
                    s("unseenInventoryItems"),
                    dict(vec![(s("ShipCargo_1"), setting(i(n)))]),
                ),
            ])
        };
        let (src, tgt) = (char_file(1), char_file(2));
        let out = merge(&marshal::dump(&src), &marshal::dump(&tgt)).unwrap();
        let root = marshal::load(&out.data).unwrap();
        let (ui, tgt_ui) = (get(&root, "ui").unwrap(), get(&tgt, "ui").unwrap());
        for key in [
            "autopilot_waypoints",
            "invTreeViewEntryToggle_StationShips",
            "industry_b:1135_a:1_runs",
            "market_value",
        ] {
            assert_eq!(get(ui, key), get(tgt_ui, key), "{key}");
        }
        for group in ["notifications", "unseenInventoryItems"] {
            assert_eq!(get(&root, group), get(&tgt, group), "{group}");
        }
        // The ship HUD's options are layout: synced.
        assert_eq!(get(ui, "shipuialigntop"), Some(&setting(i(1))));
    }

    #[test]
    fn keeps_the_targets_contracts_owner() {
        let char_file = |owner, status| {
            dict(vec![(
                s("ui"),
                dict(vec![
                    (s("mycontracts_filter_owner"), setting(s(owner))),
                    (s("mycontracts_filter_status"), setting(i(status))),
                ]),
            )])
        };
        let (src, tgt) = (char_file("Source Pilot", 0), char_file("Target Pilot", 1));
        let out = merge(&marshal::dump(&src), &marshal::dump(&tgt)).unwrap();
        let root = marshal::load(&out.data).unwrap();
        let ui = get(&root, "ui").unwrap();
        assert_eq!(
            get(ui, "mycontracts_filter_owner"),
            Some(&setting(s("Target Pilot")))
        );
        // The other filters don't name anyone: synced.
        assert_eq!(get(ui, "mycontracts_filter_status"), Some(&setting(i(0))));
    }

    #[test]
    fn keeps_the_targets_selected_stack_tabs() {
        let tabs = |intel, chat, overview| {
            dict(vec![(
                s("tabgroups"),
                dict(vec![
                    (s("34"), setting(i(intel))),
                    (
                        s("34_names"),
                        setting(s(if intel == 0 { "wc.Dek" } else { "wc.Vale" })),
                    ),
                    (s("ChatWindowStack"), setting(i(chat))),
                    (s("overviewTabs"), setting(i(overview))),
                ]),
            )])
        };
        let (src, tgt) = (tabs(0, 2, 1), tabs(1, 4, 3));
        let out = merge(&marshal::dump(&src), &marshal::dump(&tgt)).unwrap();
        let root = marshal::load(&out.data).unwrap();
        let (got, want) = (
            get(&root, "tabgroups").unwrap(),
            get(&tgt, "tabgroups").unwrap(),
        );
        for key in ["34", "34_names", "ChatWindowStack"] {
            assert_eq!(get(got, key), get(want, key), "{key}");
        }
        // The overview is layout: synced.
        assert_eq!(get(got, "overviewTabs"), Some(&setting(i(1))));
    }

    #[test]
    fn drops_kept_settings_the_target_lacks() {
        let src = dict(vec![
            (s("autoreload"), dict(vec![(i(1), i(1))])),
            (s("x"), i(1)),
        ]);
        let tgt = dict(vec![(s("x"), i(2))]);
        let out = merge(&marshal::dump(&src), &marshal::dump(&tgt)).unwrap();
        assert_eq!(
            marshal::load(&out.data).unwrap(),
            dict(vec![(s("x"), i(1))])
        );
    }

    #[test]
    fn unescapes_tags_like_the_regex() {
        assert_eq!(
            unescape_tags("&lt;color=0xFF66CCFF&gt;Ships&lt;/color&gt;"),
            "<color=0xFF66CCFF>Ships</color>"
        );
        assert_eq!(unescape_tags("&lt;b&gt;x&lt;/b&gt; ✓"), "<b>x</b> ✓");
        // Not tags: left alone.
        assert_eq!(unescape_tags("a &lt; b &gt; c"), "a &lt; b &gt; c");
        assert_eq!(unescape_tags("&lt;1&gt;"), "&lt;1&gt;");
        assert_eq!(unescape_tags("&lt;a=x&amp;&gt;"), "&lt;a=x&amp;&gt;");
        assert_eq!(unescape_tags("&lt;&lt;b&gt;"), "&lt;<b>");
    }

    #[test]
    fn fixes_tags_and_handles_duplicates() {
        let esc = "&lt;color=0xFF66CCFF&gt;Ships&lt;/color&gt;";
        let good = "<color=0xFF66CCFF>Ships</color>";
        let root = dict(vec![(
            s("overview"),
            dict(vec![
                // Same settings under both names: the escaped one is dropped.
                (s(good), i(1)),
                (s(esc), i(1)),
                // Different settings: the escaped (newer) one wins.
                (u("<b>Drones</b>"), i(1)),
                (u("&lt;b&gt;Drones&lt;/b&gt;"), i(2)),
                (s("label"), s(esc)),
            ]),
        )]);
        let out = fix_tags(&marshal::dump(&root)).unwrap();
        let fixed = marshal::load(&out.data.unwrap()).unwrap();
        let ov = get(&fixed, "overview").unwrap();
        let Node::Dict(items) = ov else { panic!() };
        assert_eq!(items.len(), 3);
        assert_eq!(get(ov, good), Some(&i(1)));
        assert_eq!(get(ov, "<b>Drones</b>"), Some(&i(2)));
        assert_eq!(get(ov, "label").unwrap().key_str(), Some(good));
        assert_eq!(
            out.changes,
            vec![
                format!("fixed     overview: {good}"),
                "fixed     overview: <b>Drones</b>".to_string(),
                format!("fixed     overview/label: {good}"),
                format!("dropped   overview/{good}: duplicate with the same settings"),
                "replaced  overview/<b>Drones</b>: by the newer one saved with escaped tags"
                    .to_string(),
            ]
        );
    }

    #[test]
    fn nothing_to_fix_writes_nothing() {
        let root = dict(vec![(s("a"), s("plain &lt; text"))]);
        let out = fix_tags(&marshal::dump(&root)).unwrap();
        assert!(out.data.is_none());
        assert!(out.changes.is_empty());
    }
}
