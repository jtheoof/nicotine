//! Copying graphics settings between launcher settings profiles: the
//! `device:` section of `core_public__.yaml` (quality, resolution, window
//! mode, UI scale), e.g. from Default (full graphics, for a main) to a
//! low-graphics profile for alts. Graphics are never copied between
//! characters.

use super::layout::Layout;
use super::sync::Staged;

const FILE: &str = "core_public__.yaml";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    Same(String),
    Removed(String),
    Added(String),
}

#[derive(Debug, Clone)]
pub struct GraphicsPlan {
    pub from: String,
    pub to: String,
    /// The target has no settings file yet; it becomes a copy of the
    /// source's (so audio and UI settings are there too).
    pub new_file: bool,
    /// The device section, old against new.
    pub diff: Vec<Line>,
    pub staged: Staged,
}

impl GraphicsPlan {
    pub fn is_empty(&self) -> bool {
        self.staged.writes.is_empty()
    }
}

/// Lines with their newline; a last line without one gets it, as awk
/// would print it.
fn lines(text: &str) -> Vec<String> {
    text.split_inclusive('\n')
        .map(|l| {
            if l.ends_with('\n') {
                l.to_string()
            } else {
                format!("{l}\n")
            }
        })
        .collect()
}

/// A top-level key line ends a section: it starts with neither a space
/// nor a dash.
fn ends_section(line: &str) -> bool {
    line.chars()
        .next()
        .is_some_and(|c| c != ' ' && c != '-' && c != '\n')
}

/// The `device:` section: its line and every line up to the next
/// top-level key.
pub(super) fn device_block(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut on = false;
    for line in lines(text) {
        if line.starts_with("device:") {
            on = true;
            out.push(line);
            continue;
        }
        if on && ends_section(&line) {
            on = false;
        }
        if on {
            out.push(line);
        }
    }
    out
}

/// `text` with its device section replaced by `block` (or `block`
/// appended, if it has none).
pub(super) fn replace_block(text: &str, block: &[String]) -> String {
    let mut out = String::new();
    let (mut skip, mut done) = (false, false);
    for line in lines(text) {
        if line.starts_with("device:") {
            out.extend(block.iter().cloned());
            skip = true;
            done = true;
            continue;
        }
        if skip && ends_section(&line) {
            skip = false;
        }
        if !skip {
            out.push_str(&line);
        }
    }
    if !done {
        out.extend(block.iter().cloned());
    }
    out
}

/// A line diff (longest common subsequence; the sections are small).
fn diff(old: &[String], new: &[String]) -> Vec<Line> {
    let (n, m) = (old.len(), new.len());
    let mut lcs = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if old[i] == new[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let strip = |s: &String| s.trim_end_matches('\n').to_string();
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < n || j < m {
        if i < n && j < m && old[i] == new[j] {
            out.push(Line::Same(strip(&old[i])));
            i += 1;
            j += 1;
        } else if j < m && (i == n || lcs[i][j + 1] >= lcs[i + 1][j]) {
            out.push(Line::Added(strip(&new[j])));
            j += 1;
        } else {
            out.push(Line::Removed(strip(&old[i])));
            i += 1;
        }
    }
    out
}

pub fn plan(layout: &Layout, from: &str, to: &str) -> Result<GraphicsPlan, String> {
    let from_dir = layout.profile_dir(from);
    let to_dir = layout.profile_dir(to);
    if from_dir == to_dir {
        return Err("From and To are the same profile".into());
    }
    if !to_dir.is_dir() {
        return Err(format!(
            "no profile {to} yet; create it in the launcher first"
        ));
    }
    let sf = from_dir.join(FILE);
    let tf = to_dir.join(FILE);
    let src = std::fs::read_to_string(&sf).map_err(|_| {
        format!(
            "no {} yet; log in once with profile {from}",
            layout.show(&sf)
        )
    })?;
    let block = device_block(&src);
    if block.is_empty() {
        return Err(format!("no device section in {}", layout.show(&sf)));
    }
    let old = match std::fs::read_to_string(&tf) {
        Ok(s) => Some(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("can't read {}: {e}", layout.show(&tf))),
    };
    let mut staged = Staged::default();
    staged.watch(&sf);
    let (new, diff) = match &old {
        Some(old) => (replace_block(old, &block), diff(&device_block(old), &block)),
        None => (src.clone(), diff(&[], &block)),
    };
    if old.as_deref() != Some(new.as_str()) {
        staged.write(tf, new.into_bytes());
    }
    Ok(GraphicsPlan {
        from: from.to_string(),
        to: to.to_string(),
        new_file: old.is_none(),
        diff,
        staged,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str =
        "audio:\n  volume: 1\ndevice:\n  quality: high\n  - x\n\n  scale: 1.0\nui:\n  a: 1";
    const TGT: &str = "device:\n  quality: low\n  scale: 1.0\nui:\n  a: 2\n";

    #[test]
    fn extracts_and_replaces_the_device_section() {
        let block = device_block(SRC);
        assert_eq!(
            block.concat(),
            "device:\n  quality: high\n  - x\n\n  scale: 1.0\n"
        );
        assert_eq!(
            replace_block(TGT, &block),
            "device:\n  quality: high\n  - x\n\n  scale: 1.0\nui:\n  a: 2\n"
        );
        assert_eq!(
            replace_block("ui:\n  a: 2", &block),
            format!("ui:\n  a: 2\n{}", block.concat())
        );
    }

    #[test]
    fn diffs_lines() {
        let old = lines(TGT);
        let new = device_block(SRC);
        let d = diff(&device_block(TGT), &new);
        assert_eq!(d[0], Line::Same("device:".into()));
        assert!(d.contains(&Line::Removed("  quality: low".into())));
        assert!(d.contains(&Line::Added("  quality: high".into())));
        assert!(d.contains(&Line::Same("  scale: 1.0".into())));
        assert_eq!(old.len(), 5);
    }
}
