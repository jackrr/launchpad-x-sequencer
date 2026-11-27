use std::io::ErrorKind;
use std::path::Path;

use serde::Deserialize;

use crate::model::{Cc, MAX_VALUE};

/// Files here override the built-in profiles of the same name.
pub const PROFILES_DIR: &str = "profiles";

const BUILT_IN: [(&str, &str); 2] = [
    ("gr1", include_str!("../profiles/gr1.toml")),
    ("generic", include_str!("../profiles/generic.toml")),
];

/// What a CC fader sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mapping {
    /// 7-bit: the top 7 bits of the value.
    Cc(u8),
    Nrpn(u16),
}

impl Mapping {
    /// What goes on the wire for a 14-bit `value`.
    pub fn wire(self, value: i16) -> u16 {
        let value = value.clamp(0, MAX_VALUE) as u16;
        match self {
            Mapping::Cc(_) => value >> 7,
            Mapping::Nrpn(_) => value,
        }
    }

    /// Controller and value byte pairs, without a status byte.
    pub fn data(self, value: i16) -> Vec<u8> {
        let wire = self.wire(value);
        match self {
            Mapping::Cc(number) => vec![number, wire as u8],
            Mapping::Nrpn(number) => vec![
                99,
                (number >> 7) as u8,
                98,
                (number & 0x7F) as u8,
                6,
                (wire >> 7) as u8,
                38,
                (wire & 0x7F) as u8,
            ],
        }
    }
}

/// Maps the CC faders of one instrument to CC or NRPN numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    mappings: [Option<Mapping>; Cc::ALL.len()],
}

impl Profile {
    pub fn gr1() -> Profile {
        Profile::built_in("gr1").unwrap()
    }

    pub fn generic() -> Profile {
        Profile::built_in("generic").unwrap()
    }

    fn built_in(name: &str) -> Option<Profile> {
        let (_, text) = BUILT_IN.iter().find(|(n, _)| *n == name)?;
        Some(Profile::parse(text).expect("built-in profiles parse"))
    }

    /// `<dir>/<name>.toml`, or else the built-in profile `name`.
    pub fn load(name: &str, dir: &Path) -> Result<Profile, String> {
        let path = dir.join(format!("{name}.toml"));
        match std::fs::read_to_string(&path) {
            Ok(text) => Profile::parse(&text).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                Profile::built_in(name).ok_or_else(|| format!("no profile named {name:?}"))
            }
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn parse(text: &str) -> Result<Profile, String> {
        let file: File = toml::from_str(text).map_err(|e| e.to_string())?;
        let entries = [
            (Cc::Tune, file.tune),
            (Cc::Position, file.position),
            (Cc::Density, file.density),
            (Cc::Grain, file.grain),
            (Cc::Spray, file.spray),
            (Cc::Volume, file.volume),
            (Cc::PanSpray, file.pan_spray),
        ];
        let mut mappings = [None; Cc::ALL.len()];
        for (cc, entry) in entries {
            mappings[cc as usize] = entry.map(|e| e.mapping(cc)).transpose()?;
        }
        Ok(Profile {
            name: file.name,
            mappings,
        })
    }

    /// `None` if the profile leaves the fader out.
    pub fn mapping(&self, cc: Cc) -> Option<Mapping> {
        self.mappings[cc as usize]
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    name: String,
    tune: Option<Entry>,
    position: Option<Entry>,
    density: Option<Entry>,
    grain: Option<Entry>,
    spray: Option<Entry>,
    volume: Option<Entry>,
    pan_spray: Option<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    cc: Option<u16>,
    nrpn: Option<u16>,
}

impl Entry {
    fn mapping(self, cc: Cc) -> Result<Mapping, String> {
        match (self.cc, self.nrpn) {
            (Some(n), None) if n <= 127 => Ok(Mapping::Cc(n as u8)),
            (None, Some(n)) if n <= MAX_VALUE as u16 => Ok(Mapping::Nrpn(n)),
            (Some(n), None) => Err(format!("{cc:?}: cc {n} is above 127")),
            (None, Some(n)) => Err(format!("{cc:?}: nrpn {n} is above {MAX_VALUE}")),
            _ => Err(format!("{cc:?}: give exactly one of cc or nrpn")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gr1_sends_position_and_tune_as_nrpn_and_the_rest_as_cc() {
        let gr1 = Profile::gr1();
        assert_eq!(gr1.name, "GR-1");
        assert_eq!(
            Cc::ALL.map(|cc| gr1.mapping(cc)),
            [
                Some(Mapping::Nrpn(67)),
                Some(Mapping::Nrpn(2)),
                Some(Mapping::Cc(3)),
                Some(Mapping::Cc(4)),
                Some(Mapping::Cc(5)),
                Some(Mapping::Cc(7)),
                Some(Mapping::Cc(10)),
            ],
            "tune, position, density, grain, spray, volume, pan spray"
        );
    }

    #[test]
    fn generic_sends_general_purpose_ccs() {
        let generic = Profile::generic();
        assert_eq!(
            Cc::ALL.map(|cc| generic.mapping(cc)),
            [20, 16, 17, 18, 19, 7, 21].map(|n| Some(Mapping::Cc(n)))
        );
    }

    #[test]
    fn nrpn_matches_the_gr1_manuals_example() {
        assert_eq!(
            Mapping::Nrpn(2).data(16181),
            vec![0x63, 0x00, 0x62, 0x02, 0x06, 0x7E, 0x26, 0x35],
            "position = 16181"
        );
        assert_eq!(Mapping::Nrpn(200).data(1), vec![99, 1, 98, 72, 6, 0, 38, 1]);
    }

    #[test]
    fn a_cc_sends_the_top_7_bits() {
        assert_eq!(Mapping::Cc(3).data(16383), vec![3, 127]);
        assert_eq!(Mapping::Cc(3).data(8191), vec![3, 63]);
        assert_eq!(Mapping::Cc(3).data(8192), vec![3, 64]);
        assert_eq!(Mapping::Cc(3).wire(130), Mapping::Cc(3).wire(200));
        assert_ne!(Mapping::Nrpn(3).wire(130), Mapping::Nrpn(3).wire(200));
    }

    #[test]
    fn parsing_reports_bad_entries_and_allows_leaving_faders_out() {
        let p = Profile::parse("name = \"Mono\"\ndensity = { cc = 74 }").unwrap();
        assert_eq!(p.name, "Mono");
        assert_eq!(p.mapping(Cc::Density), Some(Mapping::Cc(74)));
        assert_eq!(p.mapping(Cc::Tune), None);
        for bad in [
            "name = \"x\"\ntune = { cc = 1, nrpn = 2 }",
            "name = \"x\"\ntune = {}",
            "name = \"x\"\ntune = { cc = 128 }",
            "name = \"x\"\ntune = { nrpn = 16384 }",
            "name = \"x\"\nfilter = { cc = 1 }",
            "tune = { cc = 1 }",
        ] {
            assert!(Profile::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_file_overrides_the_built_in_profile_and_unknown_names_fail() {
        let dir = std::env::temp_dir().join(format!("profiles-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(Profile::load("gr1", &dir), Ok(Profile::gr1()));
        std::fs::write(dir.join("gr1.toml"), "name = \"Mine\"\ntune = { cc = 9 }").unwrap();
        let mine = Profile::load("gr1", &dir).unwrap();
        assert_eq!(
            (mine.name.as_str(), mine.mapping(Cc::Tune)),
            ("Mine", Some(Mapping::Cc(9)))
        );
        std::fs::write(dir.join("broken.toml"), "name = 3").unwrap();
        assert!(
            Profile::load("broken", &dir)
                .unwrap_err()
                .contains("broken.toml")
        );
        assert!(Profile::load("nope", &dir).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
