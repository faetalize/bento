//! The config and the files it includes, read in the order bento reads them: a file's nodes in
//! order, with each `include` read where it's included.

use std::path::{Path, PathBuf};

use gtk::glib;

use crate::kdl::{Document, Value};

/// How deep bento follows includes.
const MAX_DEPTH: u32 = 10;

/// Calls `f` with each top-level node of the config at `main` and the files it includes, in the
/// order bento reads them, and the file it's in, until `f` returns true. Returns whether it did.
pub fn walk(main: &Path, f: &mut dyn FnMut(&Path, &str, &[Value]) -> bool) -> bool {
    walk_in(main, f, 0)
}

fn walk_in(file: &Path, f: &mut dyn FnMut(&Path, &str, &[Value]) -> bool, depth: u32) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    let Some(doc) = std::fs::read_to_string(file)
        .ok()
        .and_then(|text| Document::parse(text).ok())
    else {
        return false;
    };
    for (name, args) in doc.top_level() {
        if name == "include" {
            if let Some(Value::Str(included)) = args.first() {
                if walk_in(&include_path(file, included), f, depth + 1) {
                    return true;
                }
            }
        } else if f(file, &name, &args) {
            return true;
        }
    }
    false
}

/// The file an `include` in `from` names: from the home folder for `~`, or from `from`'s folder.
pub fn include_path(from: &Path, name: &str) -> PathBuf {
    match Path::new(name).strip_prefix("~") {
        Ok(rest) => glib::home_dir().join(rest),
        Err(_) => from.parent().unwrap_or(Path::new("")).join(name),
    }
}
