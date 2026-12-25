//! The languages and regions the system has or can generate, with their names in their own
//! language and in English, as the C library's own files name them.

use std::collections::HashSet;
use std::path::Path;

const SUPPORTED: &str = "/usr/share/i18n/SUPPORTED";
const SOURCES: &str = "/usr/share/i18n/locales";

#[derive(Debug, Clone, PartialEq)]
pub struct Named {
    /// Its name to the system, like `de_DE.UTF-8`.
    pub id: String,
    /// `Deutsch (Deutschland)`.
    pub name: String,
    /// `German (Germany)`.
    pub english: String,
}

/// Every locale to pick from, by name: those the system has, and where it generates them itself
/// as they're picked, those it can.
pub fn all() -> Vec<Named> {
    let mut ids = Vec::new();
    // What `localed` looks for before it generates one.
    if Path::new("/etc/locale.gen").exists()
        && ["/usr/bin/locale-gen", "/usr/sbin/locale-gen"]
            .iter()
            .any(|path| Path::new(path).exists())
    {
        ids = supported(&std::fs::read_to_string(SUPPORTED).unwrap_or_default());
    }
    ids.extend(installed());
    let mut seen = HashSet::new();
    let mut all: Vec<Named> = ids
        .into_iter()
        .filter(|id| seen.insert(plain(id)))
        .map(|id| named(&id))
        .collect();
    all.sort_by_cached_key(|locale| locale.name.to_lowercase());
    all
}

/// Whether two names are one locale's, like `en_GB.UTF-8` and `en_GB.utf8`.
pub fn same(a: &str, b: &str) -> bool {
    plain(a) == plain(b)
}

/// A name without its encoding, which is UTF-8 for all that are listed.
fn plain(id: &str) -> String {
    let (name, modifier) = id.split_once('@').unwrap_or((id, ""));
    let name = name.split('.').next().unwrap_or_default();
    match modifier {
        "" => name.to_owned(),
        modifier => format!("{name}@{modifier}"),
    }
}

/// The UTF-8 locales in the C library's list of those it can generate.
fn supported(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.trim().split_once(char::is_whitespace))
        .filter(|(id, encoding)| encoding.trim() == "UTF-8" && !is_none(id))
        .map(|(id, _)| id.to_owned())
        .collect()
}

/// Whether it's no language's, like `C`.
fn is_none(id: &str) -> bool {
    matches!(plain(id).as_str(), "C" | "POSIX")
}

fn installed() -> Vec<String> {
    let Ok(output) = std::process::Command::new("locale").arg("-a").output() else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|id| {
            let id = id.to_lowercase();
            id.contains(".utf8") || id.contains(".utf-8")
        })
        .filter(|id| !is_none(id))
        .map(str::to_owned)
        .collect()
}

/// The names of the locale called `id`, or `id` itself where nothing names it.
pub fn named(id: &str) -> Named {
    let plain = plain(id);
    let names = from_source(&plain).or_else(|| from_library(id));
    let (name, english) = names.unwrap_or_else(|| (plain.clone(), String::new()));
    Named {
        id: id.to_owned(),
        name,
        english,
    }
}

/// `Deutsch (Deutschland)` and `German (Germany)`, from what a locale says of itself.
fn compose(
    language: Option<String>,
    region: Option<String>,
    english: Option<String>,
    territory: Option<String>,
) -> Option<(String, String)> {
    let join = |language: &str, region: Option<&str>| {
        let mut letters = language.chars();
        let capital = letters.next().map(|c| c.to_uppercase().to_string());
        let language = capital.unwrap_or_default() + letters.as_str();
        match region {
            Some(region) => format!("{language} ({region})"),
            None => language,
        }
    };
    let own = language.as_deref().or(english.as_deref())?;
    let english = english.as_deref().unwrap_or(own);
    let region = region.as_deref().or(territory.as_deref());
    Some((
        join(own, region),
        join(english, territory.as_deref().or(region)),
    ))
}

/// The names in the file a locale is generated from.
fn from_source(plain: &str) -> Option<(String, String)> {
    let read = |name: &str| {
        let text = std::fs::read(Path::new(SOURCES).join(name)).ok()?;
        Some(String::from_utf8_lossy(&text).into_owned())
    };
    let text = read(plain)?;
    // A variant's file copies most of what its region's says.
    let (base, variant) = plain.split_once('@').unwrap_or((plain, ""));
    let base = (!variant.is_empty()).then(|| read(base)).flatten();
    let get =
        |key: &str| value(&text, key).or_else(|| base.as_deref().and_then(|text| value(text, key)));
    let own = value(&text, "lang_name").is_some();
    let (mut name, mut english) = compose(
        get("lang_name"),
        get("country_name"),
        get("language"),
        get("territory"),
    )?;
    if !variant.is_empty() {
        // Its own name may already tell it apart, as in another script.
        if !own {
            name = format!("{name}, {variant}");
        }
        english = format!("{english}, {variant}");
    }
    Some((name, english))
}

/// The value of `key` in a locale's source, like `lang_name "Deutsch"`.
fn value(text: &str, key: &str) -> Option<String> {
    let line = text.lines().find_map(|line| {
        let rest = line.trim_start().strip_prefix(key)?;
        rest.starts_with(char::is_whitespace).then_some(rest)
    })?;
    let value = line.trim().strip_prefix('"')?.split('"').next()?;
    let value = unescape(value);
    (!value.is_empty()).then_some(value)
}

/// Older sources write letters as `<U00E9>`.
fn unescape(value: &str) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some((before, after)) = rest.split_once("<U") {
        out.push_str(before);
        let letter = after.split_once('>').and_then(|(code, rest)| {
            let letter = char::from_u32(u32::from_str_radix(code, 16).ok()?)?;
            Some((letter, rest))
        });
        match letter {
            Some((letter, after)) => {
                out.push(letter);
                rest = after;
            }
            None => {
                out.push_str("<U");
                rest = after;
            }
        }
    }
    out + rest
}

/// The names in the generated locale, for systems without the sources.
#[cfg(target_env = "gnu")]
fn from_library(id: &str) -> Option<(String, String)> {
    use std::ffi::{CStr, CString};

    // glibc's `_NL_ITEM`: a category, and a value's place in it.
    const ADDRESS_COUNTRY: libc::nl_item = (libc::LC_ADDRESS << 16) + 1;
    const ADDRESS_LANGUAGE: libc::nl_item = (libc::LC_ADDRESS << 16) + 8;
    const IDENTIFICATION_LANGUAGE: libc::nl_item = (libc::LC_IDENTIFICATION << 16) + 7;
    const IDENTIFICATION_TERRITORY: libc::nl_item = (libc::LC_IDENTIFICATION << 16) + 8;

    let id = CString::new(id).ok()?;
    let locale = unsafe { libc::newlocale(libc::LC_ALL_MASK, id.as_ptr(), std::ptr::null_mut()) };
    if locale.is_null() {
        return None;
    }
    let get = |item| {
        let text = unsafe { libc::nl_langinfo_l(item, locale) };
        if text.is_null() {
            return None;
        }
        let text = unsafe { CStr::from_ptr(text) }.to_str().ok()?;
        (!text.is_empty()).then(|| text.to_owned())
    };
    let names = compose(
        get(ADDRESS_LANGUAGE),
        get(ADDRESS_COUNTRY),
        get(IDENTIFICATION_LANGUAGE),
        get(IDENTIFICATION_TERRITORY),
    );
    unsafe { libc::freelocale(locale) };
    names
}

#[cfg(not(target_env = "gnu"))]
fn from_library(_id: &str) -> Option<(String, String)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_lists_the_utf8_locales_once_each() {
        let text = "aa_ER UTF-8\nbe_BY.UTF-8 UTF-8\nbe_BY CP1251\nde_DE@euro ISO-8859-15\n\
                    C.UTF-8 UTF-8\nsr_RS@latin UTF-8\n";
        assert_eq!(supported(text), ["aa_ER", "be_BY.UTF-8", "sr_RS@latin"]);
        assert!(same("en_GB.UTF-8", "en_GB.utf8"));
        assert!(same("sr_RS@latin", "sr_RS.UTF-8@latin"));
        assert!(!same("sr_RS@latin", "sr_RS.UTF-8"));
    }

    #[test]
    fn it_reads_names_from_a_locales_source() {
        let text = "comment_char %\nlanguage   \"Norwegian Bokm<U00E5>l\"\nterritory \"Norway\"\n\
                    LC_ADDRESS\nlang_name    \"norsk bokmål\"\ncountry_name \"Norge\"\nlang_ab \"no\"\n";
        assert_eq!(value(text, "lang_name").unwrap(), "norsk bokmål");
        assert_eq!(value(text, "language").unwrap(), "Norwegian Bokmål");
        assert_eq!(value(text, "lang"), None);
        let get = |key| value(text, key);
        assert_eq!(
            compose(
                get("lang_name"),
                get("country_name"),
                get("language"),
                get("territory")
            )
            .unwrap(),
            (
                String::from("Norsk bokmål (Norge)"),
                String::from("Norwegian Bokmål (Norway)")
            )
        );
        assert_eq!(unescape("a<Ub"), "a<Ub");
    }
}
