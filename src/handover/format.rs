//! The handover's versions, and conversions between them.
//!
//! A handover is JSON whose `version` names its format. A build reads and writes every version
//! from [`OLDEST`] to [`VERSION`]: it converts what an older build wrote up to its own format,
//! and what it writes for an older build down to that build's. Whichever way a restart goes, the
//! newer of the two builds knows both formats and does the conversion.
//!
//! To change the format:
//!
//! 1. bump [`VERSION`];
//! 2. add a [`Migration`] to the new version, whose `up` turns a handover of the version before
//!    into the new format and whose `down` turns it back;
//! 3. add `samples/v<VERSION>.json`, the newest sample converted up, and list it in the tests.
//!
//! The tests check that the newest sample is exactly what this build writes, so a change to the
//! format without a new version fails them, and that every sample converts into every other.

use anyhow::{bail, ensure, Context};
use serde_json::Value;

/// The handover format this build writes for a build as new as itself.
pub const VERSION: u32 = 4;

/// The oldest handover format this build reads and writes.
pub const OLDEST: u32 = VERSION - MIGRATIONS.len() as u32;

/// One change to the handover format.
pub struct Migration {
    /// The version it converts to, from the one before it.
    pub to: u32,
    /// Turns a handover of version `to - 1` into version `to`.
    pub up: fn(&mut Value) -> anyhow::Result<()>,
    /// Turns a handover of version `to` back into version `to - 1`.
    pub down: fn(&mut Value) -> anyhow::Result<()>,
}

/// The changes to the format, oldest first. Version 2 is where conversions start.
const MIGRATIONS: &[Migration] = &[
    Migration {
        to: 3,
        up: next_id_up,
        down: next_id_down,
    },
    Migration {
        to: 4,
        up: selections_up,
        down: selections_down,
    },
];

/// Version 3: each app's record has `next_id`, one past the highest id the app ever gave an
/// object. A version 2 record doesn't know it, so it gets room for this many objects past the
/// highest id it makes: room the app doesn't use costs only placeholders during the replay.
const NEXT_ID_ROOM: u64 = 1000;

fn next_id_up(handover: &mut Value) -> anyhow::Result<()> {
    for record in records(handover)? {
        let requests = record
            .get("requests")
            .and_then(Value::as_array)
            .context("a record has no requests")?;
        let highest = requests
            .iter()
            .filter_map(|request| request.get("creates")?.as_array())
            .flatten()
            .filter_map(|created| created.get(0)?.as_u64())
            .max()
            .unwrap_or(1);
        record.insert(
            String::from("next_id"),
            Value::from(highest + 1 + NEXT_ID_ROOM),
        );
    }
    Ok(())
}

fn next_id_down(handover: &mut Value) -> anyhow::Result<()> {
    for record in records(handover)? {
        record.remove("next_id");
    }
    Ok(())
}

/// Version 4: each app's record has `selections`, the clipboard and primary selection the app
/// owns, by the source that offers each. A version 3 record doesn't know them, as that bento
/// didn't keep them.
fn selections_up(handover: &mut Value) -> anyhow::Result<()> {
    for record in records(handover)? {
        record.insert(String::from("selections"), Value::Array(Vec::new()));
    }
    Ok(())
}

fn selections_down(handover: &mut Value) -> anyhow::Result<()> {
    for record in records(handover)? {
        record.remove("selections");
    }
    Ok(())
}

/// Each app's record.
fn records(handover: &mut Value) -> anyhow::Result<Vec<&mut serde_json::Map<String, Value>>> {
    let clients = handover
        .get_mut("clients")
        .and_then(Value::as_array_mut)
        .context("it has no list of apps")?;
    clients
        .iter_mut()
        .map(|app| {
            app.get_mut("record")
                .and_then(Value::as_object_mut)
                .context("an app has no record")
        })
        .collect()
}

/// The version a handover is in.
pub fn version_of(handover: &Value) -> anyhow::Result<u32> {
    let version = handover
        .get("version")
        .and_then(Value::as_u64)
        .context("it doesn't say its version")?;
    u32::try_from(version).context("its version is out of range")
}

/// Converts `handover` to version `to`.
pub fn convert(handover: &mut Value, to: u32) -> anyhow::Result<()> {
    convert_with(MIGRATIONS, VERSION, handover, to)
}

/// Converts `handover` to version `to` with `migrations`, the last of which converts to `newest`.
fn convert_with(
    migrations: &[Migration],
    newest: u32,
    handover: &mut Value,
    to: u32,
) -> anyhow::Result<()> {
    let oldest = newest - migrations.len() as u32;
    let from = version_of(handover)?;
    for version in [from, to] {
        ensure!(
            (oldest..=newest).contains(&version),
            "it's about version {version}, and this build knows versions {oldest} to {newest}"
        );
    }

    if from < to {
        for migration in migrations.iter().filter(|m| from < m.to && m.to <= to) {
            (migration.up)(handover)
                .with_context(|| format!("error converting up to version {}", migration.to))?;
            set_version(handover, migration.to)?;
        }
    } else {
        for migration in migrations
            .iter()
            .rev()
            .filter(|m| to < m.to && m.to <= from)
        {
            (migration.down)(handover)
                .with_context(|| format!("error converting down from version {}", migration.to))?;
            set_version(handover, migration.to - 1)?;
        }
    }
    Ok(())
}

fn set_version(handover: &mut Value, version: u32) -> anyhow::Result<()> {
    let Some(object) = handover.as_object_mut() else {
        bail!("it isn't a JSON object");
    };
    object.insert(String::from("version"), Value::from(version));
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn migrations_lead_to_this_version() {
        for (i, migration) in MIGRATIONS.iter().enumerate() {
            assert_eq!(migration.to, OLDEST + 1 + i as u32);
        }
    }

    /// Version 3 adds `extra`, and version 4 renames `name` to `title`.
    const FAKE: &[Migration] = &[
        Migration {
            to: 3,
            up: |h| {
                h["extra"] = json!(0);
                Ok(())
            },
            down: |h| {
                h.as_object_mut().unwrap().remove("extra");
                Ok(())
            },
        },
        Migration {
            to: 4,
            up: |h| {
                let object = h.as_object_mut().unwrap();
                let name = object.remove("name").context("no name")?;
                object.insert(String::from("title"), name);
                Ok(())
            },
            down: |h| {
                let object = h.as_object_mut().unwrap();
                let title = object.remove("title").context("no title")?;
                object.insert(String::from("name"), title);
                Ok(())
            },
        },
    ];

    #[test]
    fn converts_up_and_down_step_by_step() {
        let v2 = json!({"version": 2, "name": "a"});
        let v3 = json!({"version": 3, "name": "a", "extra": 0});
        let v4 = json!({"version": 4, "title": "a", "extra": 0});

        let mut handover = v2.clone();
        convert_with(FAKE, 4, &mut handover, 4).unwrap();
        assert_eq!(handover, v4);
        convert_with(FAKE, 4, &mut handover, 3).unwrap();
        assert_eq!(handover, v3);
        convert_with(FAKE, 4, &mut handover, 2).unwrap();
        assert_eq!(handover, v2);
        convert_with(FAKE, 4, &mut handover, 2).unwrap();
        assert_eq!(handover, v2);
    }

    #[test]
    fn refuses_versions_it_doesnt_know() {
        let mut too_old = json!({"version": 1});
        assert!(convert_with(FAKE, 4, &mut too_old, 4).is_err());
        let mut too_new = json!({"version": 5});
        assert!(convert_with(FAKE, 4, &mut too_new, 4).is_err());
        let mut handover = json!({"version": 2, "name": "a"});
        assert!(convert_with(FAKE, 4, &mut handover, 5).is_err());
        assert!(convert_with(FAKE, 4, &mut json!({}), 4).is_err());
    }

    #[test]
    fn a_failed_step_names_its_version() {
        let mut handover = json!({"version": 3, "extra": 0});
        let err = convert_with(FAKE, 4, &mut handover, 4).unwrap_err();
        assert!(format!("{err:#}").contains("version 4"), "{err:#}");
    }
}
