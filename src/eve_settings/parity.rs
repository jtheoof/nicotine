//! Byte-for-byte parity with the Python `eve-settings-merge` this was
//! ported from, on real settings files. Ignored by default (it needs the
//! script and real files, which are never committed). The script left
//! the dotfiles once Nicotine replaced it; take it from their history,
//! then run with:
//!
//! ```sh
//! git -C ~/.dotfiles show 94de7da:.local/bin/eve-settings-merge > <scratch dir>/eve-settings-merge
//! EVE_PARITY_DIRS=<settings_Default>:<settings_Potato> \
//! EVE_PARITY_MERGE=<scratch dir>/eve-settings-merge \
//! EVE_PARITY_OUT=<scratch dir> \
//!   cargo test parity -- --ignored --nocapture
//! ```
//!
//! Only reads the settings files; outputs go to `EVE_PARITY_OUT`.

use std::path::{Path, PathBuf};
use std::process::Command;

use super::{layout::settings_id, merge};

fn python(script: &Path, args: &[&Path]) -> (bool, String) {
    let out = Command::new("python3")
        .arg("-I")
        .arg(script)
        .args(args)
        .output()
        .expect("python3");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

#[test]
#[ignore]
fn parity_with_python() {
    let (Ok(dirs), Ok(script)) = (
        std::env::var("EVE_PARITY_DIRS"),
        std::env::var("EVE_PARITY_MERGE"),
    ) else {
        panic!("set EVE_PARITY_DIRS and EVE_PARITY_MERGE");
    };
    let out_dir = PathBuf::from(std::env::var("EVE_PARITY_OUT").unwrap_or_else(|_| {
        std::env::temp_dir()
            .join("nicotine-parity")
            .display()
            .to_string()
    }));
    std::fs::create_dir_all(&out_dir).unwrap();
    let script = PathBuf::from(script);
    let out = out_dir.join("python-out.dat");

    let (mut merges, mut fixes, mut fixed_files) = (0, 0, 0);
    for kind in ["core_char_", "core_user_"] {
        let files: Vec<PathBuf> = std::env::split_paths(&dirs)
            .flat_map(|d| std::fs::read_dir(d).unwrap())
            .map(|e| e.unwrap().path())
            .filter(|p| settings_id(p.file_name().unwrap().to_str().unwrap(), kind).is_some())
            .collect();
        for src in &files {
            let src_data = std::fs::read(src).unwrap();

            let _ = std::fs::remove_file(&out);
            let (ok, stdout) = python(&script, &[Path::new("--fix-tags"), src, &out]);
            let rust = merge::fix_tags(&src_data);
            assert_eq!(ok, rust.is_ok(), "fix-tags {}", src.display());
            if let Ok(rust) = rust {
                let changes: Vec<&str> = stdout.lines().collect();
                assert_eq!(changes, rust.changes, "fix-tags changes {}", src.display());
                match (std::fs::read(&out).ok(), rust.data) {
                    (None, None) => {}
                    (Some(py), Some(rs)) => {
                        assert!(py == rs, "fix-tags bytes differ for {}", src.display());
                        fixed_files += 1;
                    }
                    (py, rs) => panic!(
                        "fix-tags {}: python wrote {}, rust {}",
                        src.display(),
                        py.is_some(),
                        rs.is_some()
                    ),
                }
            }
            fixes += 1;

            for tgt in &files {
                if tgt == src {
                    continue;
                }
                let _ = std::fs::remove_file(&out);
                let (ok, stdout) = python(&script, &[src, tgt, &out]);
                // Nicotine keeps more than the script: compare the script's part.
                let rust = merge::merge_keeping(
                    &src_data,
                    &std::fs::read(tgt).unwrap(),
                    &merge::KEEP[..merge::SCRIPT_KEEP],
                );
                assert_eq!(
                    ok,
                    rust.is_ok(),
                    "merge {} -> {}",
                    src.display(),
                    tgt.display()
                );
                if let Ok(rust) = rust {
                    let py = std::fs::read(&out).unwrap();
                    assert!(
                        py == rust.data,
                        "merge bytes differ: {} -> {}",
                        src.display(),
                        tgt.display()
                    );
                    let kept: Vec<&str> = stdout.lines().collect();
                    assert_eq!(
                        kept,
                        rust.kept,
                        "kept list {} -> {}",
                        src.display(),
                        tgt.display()
                    );
                }
                merges += 1;
            }
        }
    }
    let _ = std::fs::remove_file(&out);
    println!("parity: {merges} merges and {fixes} fix-tags runs identical ({fixed_files} files had tags to fix)");
    assert!(merges > 0, "no settings files found in EVE_PARITY_DIRS");
}

/// The graphics copy against `eve-copy-settings`' awk, on every pair of
/// `core_public__.yaml` files in `EVE_PARITY_DIRS`.
#[test]
#[ignore]
fn graphics_parity_with_awk() {
    let dirs = std::env::var("EVE_PARITY_DIRS").expect("set EVE_PARITY_DIRS");
    let files: Vec<PathBuf> = std::env::split_paths(&dirs)
        .map(|d| d.join("core_public__.yaml"))
        .filter(|p| p.exists())
        .collect();
    let awk = |prog: &str, args: &[&str], file: &Path| -> String {
        let out = Command::new("awk")
            .args(args)
            .arg(prog)
            .arg(file)
            .output()
            .expect("awk");
        String::from_utf8(out.stdout).unwrap()
    };
    let mut n = 0;
    for src in &files {
        let block_awk = awk(
            r#"/^device:/ { on = 1; print; next } on && /^[^ -]/ { on = 0 } on"#,
            &[],
            src,
        );
        let text = std::fs::read_to_string(src).unwrap();
        let block = super::graphics::device_block(&text);
        assert_eq!(
            block.concat(),
            block_awk,
            "device block of {}",
            src.display()
        );
        let block_file =
            std::env::temp_dir().join(format!("nicotine-parity-block-{}", std::process::id()));
        std::fs::write(&block_file, &block_awk).unwrap();
        for tgt in &files {
            if tgt == src {
                continue;
            }
            let bf = format!("blockfile={}", block_file.display());
            let new_awk = awk(
                r#"BEGIN { while ((getline l < blockfile) > 0) blk = blk l "\n" }
                   /^device:/ { printf "%s", blk; skip = 1; done = 1; next }
                   skip && /^[^ -]/ { skip = 0 }
                   skip { next }
                   { print }
                   END { if (!done) printf "%s", blk }"#,
                &["-v", &bf],
                tgt,
            );
            let new =
                super::graphics::replace_block(&std::fs::read_to_string(tgt).unwrap(), &block);
            assert_eq!(new, new_awk, "{} -> {}", src.display(), tgt.display());
            n += 1;
        }
        let _ = std::fs::remove_file(&block_file);
    }
    println!("graphics parity: {n} copies identical");
    assert!(n > 0, "need two core_public__.yaml files");
}
