//! The time zones, by city and country, from the tables that come with them.

use std::path::{Path, PathBuf};

use gtk::glib;

#[derive(Debug, Clone, PartialEq)]
pub struct Zone {
    /// Its name to the system, like `America/Port_of_Spain`.
    pub id: String,
    pub city: String,
    pub country: String,
}

impl Zone {
    /// `Reykjavik, Iceland`.
    pub fn label(&self) -> String {
        if self.country.is_empty() {
            self.city.clone()
        } else {
            format!("{}, {}", self.city, self.country)
        }
    }
}

fn folder() -> PathBuf {
    let folders = std::env::var_os("TZDIR").map(PathBuf::from);
    folders
        .into_iter()
        .chain(["/usr/share/zoneinfo", "/etc/zoneinfo"].map(PathBuf::from))
        .find(|folder| folder.join("zone.tab").exists())
        .unwrap_or_else(|| PathBuf::from("/usr/share/zoneinfo"))
}

/// Every city's zone, by city, and UTC.
pub fn all() -> Vec<Zone> {
    let read =
        |name: &str| std::fs::read_to_string(Path::new(&folder()).join(name)).unwrap_or_default();
    let mut zones = parse(&read("zone.tab"), &read("iso3166.tab"));
    zones.push(named(&zones, "UTC"));
    zones.sort_by(|a, b| (&a.city, &a.country).cmp(&(&b.city, &b.country)));
    zones
}

/// The zones in `zone.tab`, whose countries are codes that `iso3166.tab` names.
fn parse(zones: &str, countries: &str) -> Vec<Zone> {
    let countries: Vec<(&str, &str)> = countries
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split_once('\t'))
        .collect();
    zones
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let (code, _, id) = (fields.next()?, fields.next()?, fields.next()?);
            let country = countries.iter().find(|(c, _)| *c == code);
            Some(Zone {
                id: id.to_owned(),
                city: city(id),
                country: country.map_or_else(String::new, |(_, name)| name.to_string()),
            })
        })
        .collect()
}

fn city(id: &str) -> String {
    id.rsplit('/').next().unwrap_or(id).replace('_', " ")
}

/// The zone called `id`, which may be one that's no city's.
pub fn named(zones: &[Zone], id: &str) -> Zone {
    let known = zones.iter().find(|zone| zone.id == id).cloned();
    known.unwrap_or_else(|| Zone {
        id: id.to_owned(),
        city: match id {
            "" => String::from("UTC"),
            "UTC" | "Etc/UTC" => String::from("UTC"),
            _ => city(id),
        },
        country: String::new(),
    })
}

/// How far a zone is from UTC, like `UTC+5:30`.
pub fn offset(at: &glib::DateTime) -> String {
    let minutes = at.utc_offset().as_minutes();
    let sign = if minutes < 0 { '−' } else { '+' };
    let (hours, rest) = (minutes.abs() / 60, minutes.abs() % 60);
    if rest == 0 {
        format!("UTC{sign}{hours}")
    } else {
        format!("UTC{sign}{hours}:{rest:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zones_are_told_by_city_and_country() {
        let zones = parse(
            "#codes\nIS\t+6409-02151\tAtlantic/Reykjavik\n\
             AR\t-5448-06818\tAmerica/Argentina/Ushuaia\tTierra del Fuego (TF)\n\
             TT\t+1039-06131\tAmerica/Port_of_Spain\n",
            "#code\tname\nIS\tIceland\nAR\tArgentina\nTT\tTrinidad & Tobago\n",
        );
        let labels: Vec<String> = zones.iter().map(Zone::label).collect();
        assert_eq!(
            labels,
            [
                "Reykjavik, Iceland",
                "Ushuaia, Argentina",
                "Port of Spain, Trinidad & Tobago"
            ]
        );
        assert_eq!(named(&zones, "Atlantic/Reykjavik"), zones[0]);
        assert_eq!(named(&zones, "Etc/UTC").label(), "UTC");
        assert_eq!(named(&zones, "Etc/GMT-3").label(), "GMT-3");
    }

    #[test]
    fn offsets_have_minutes_only_where_there_are_some() {
        let of = |zone: &str| {
            let zone = glib::TimeZone::from_identifier(Some(zone)).unwrap();
            offset(&glib::DateTime::new(&zone, 2026, 1, 15, 12, 0, 0.).unwrap())
        };
        assert_eq!(of("UTC"), "UTC+0");
        assert_eq!(of("+05:30"), "UTC+5:30");
        assert_eq!(of("-03:00"), "UTC−3");
    }
}
