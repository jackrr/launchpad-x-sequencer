use std::ffi::OsString;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::config::MAX_OUTPUTS;
use crate::model::{
    Cc, CcValues, MAX_BPM, MAX_STEPS, MAX_SWING, MAX_VALUE, MIN_BPM, MIN_SWING, Note, PATTERNS,
    Project, Scale, Step, StepLength, TRACKS, Track,
};

/// A save waits for this long without changes...
pub const QUIET: Duration = Duration::from_secs(1);
/// ...but no longer than this after the first unsaved change.
pub const MAX_WAIT: Duration = Duration::from_secs(5);

/// `$XDG_DATA_HOME/launchpad-sequencer/project.toml`, or under `~/.local/share` without it.
pub fn default_path() -> Option<PathBuf> {
    data_path(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME"))
}

fn data_path(xdg_data_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let data = xdg_data_home
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(data.join("launchpad-sequencer/project.toml"))
}

/// An empty project if there is no file yet.
pub fn load(path: &Path) -> Result<Project, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => from_toml(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Project::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Writes a temporary file beside `path` and renames it over, so `path` is never half written.
pub fn write(path: &Path, project: &Project) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let mut file = std::fs::File::create(&tmp)?;
    file.write_all(to_toml(project).as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// Leaves out whatever matches a new project, and the queued pattern.
pub fn to_toml(project: &Project) -> String {
    let file = ProjectFile {
        bpm: project.bpm,
        swing: project.swing,
        tracks: project
            .tracks
            .iter()
            .enumerate()
            .filter_map(|(i, t)| TrackFile::new(i, t))
            .collect(),
    };
    toml::to_string(&file).expect("projects serialize")
}

pub fn from_toml(text: &str) -> Result<Project, String> {
    let file: ProjectFile = toml::from_str(text).map_err(|e| e.to_string())?;
    check(
        (MIN_BPM..=MAX_BPM).contains(&file.bpm),
        format!("bpm {} is outside {MIN_BPM}–{MAX_BPM}", file.bpm),
    )?;
    check(
        (MIN_SWING..=MAX_SWING).contains(&file.swing),
        format!("swing {} is outside {MIN_SWING}–{MAX_SWING}", file.swing),
    )?;
    let mut project = Project {
        bpm: file.bpm,
        swing: file.swing,
        ..Project::default()
    };
    for t in file.tracks {
        check(
            t.index < TRACKS,
            format!("track {} does not exist", t.index),
        )?;
        let index = t.index;
        project.tracks[index] = t.track().map_err(|e| format!("track {index}: {e}"))?;
    }
    Ok(project)
}

fn check(ok: bool, error: String) -> Result<(), String> {
    if ok { Ok(()) } else { Err(error) }
}

fn changed<T: PartialEq + Clone>(value: &T, default: &T) -> Option<T> {
    (value != default).then(|| value.clone())
}

fn is_true(b: &bool) -> bool {
    *b
}

fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectFile {
    bpm: u16,
    swing: u8,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tracks: Vec<TrackFile>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TrackFile {
    index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    port: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    channel: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    length: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    step_length: Option<StepLength>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scale: Option<Scale>,
    #[serde(skip_serializing_if = "Option::is_none")]
    root: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pattern: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    muted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    probability: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_entered: Option<Vec<Note>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    base: Option<CcFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    patterns: Vec<PatternFile>,
}

impl TrackFile {
    /// `None` for a track like a new one.
    fn new(index: usize, track: &Track) -> Option<TrackFile> {
        let new = Track::new(index as u8);
        let unqueued = Track {
            queued: None,
            ..track.clone()
        };
        if unqueued == new {
            return None;
        }
        Some(TrackFile {
            index,
            port: changed(&track.port, &new.port),
            channel: changed(&track.channel, &new.channel),
            length: changed(&track.length, &new.length),
            step_length: changed(&track.step_length, &new.step_length),
            scale: changed(&track.scale, &new.scale),
            root: changed(&track.root, &new.root),
            pattern: changed(&track.pattern, &new.pattern),
            muted: changed(&track.muted, &new.muted),
            probability: changed(&track.probability, &new.probability),
            last_entered: changed(&track.last_entered, &new.last_entered),
            base: CcFile::new(&track.base),
            patterns: track
                .patterns
                .iter()
                .enumerate()
                .filter_map(|(index, p)| {
                    let steps: Vec<_> = p
                        .steps
                        .iter()
                        .enumerate()
                        .filter_map(|(i, s)| StepFile::new(i, s))
                        .collect();
                    (!steps.is_empty()).then_some(PatternFile { index, steps })
                })
                .collect(),
        })
    }

    fn track(self) -> Result<Track, String> {
        let mut t = Track::new(self.index as u8);
        t.port = self.port.unwrap_or(t.port);
        t.channel = self.channel.unwrap_or(t.channel);
        t.length = self.length.unwrap_or(t.length);
        t.step_length = self.step_length.unwrap_or(t.step_length);
        t.scale = self.scale.unwrap_or(t.scale);
        t.root = self.root.unwrap_or(t.root);
        t.pattern = self.pattern.unwrap_or(t.pattern);
        t.muted = self.muted.unwrap_or(t.muted);
        t.probability = self.probability.unwrap_or(t.probability);
        t.last_entered = self.last_entered.unwrap_or(t.last_entered);
        check(
            t.port < MAX_OUTPUTS,
            format!("port {} does not exist", t.port),
        )?;
        check(t.channel < 16, format!("channel {} is above 15", t.channel))?;
        check(
            (1..=MAX_STEPS).contains(&t.length),
            format!("length {} is outside 1–{MAX_STEPS}", t.length),
        )?;
        check(t.root < 12, format!("root {} is above 11", t.root))?;
        check(
            t.pattern < PATTERNS,
            format!("pattern {} does not exist", t.pattern),
        )?;
        check_probability(t.probability)?;
        check_notes(&t.last_entered)?;
        if let Some(base) = self.base {
            t.base = base.values()?;
        }
        for p in self.patterns {
            check(
                p.index < PATTERNS,
                format!("pattern {} does not exist", p.index),
            )?;
            for s in p.steps {
                check(
                    s.index < MAX_STEPS,
                    format!("step {} does not exist", s.index),
                )?;
                let (pattern, index) = (p.index, s.index);
                t.patterns[pattern].steps[index] = s
                    .step()
                    .map_err(|e| format!("pattern {pattern} step {index}: {e}"))?;
            }
        }
        Ok(t)
    }
}

fn check_probability(p: u8) -> Result<(), String> {
    check(p <= 100, format!("probability {p} is above 100"))
}

fn check_notes(notes: &[Note]) -> Result<(), String> {
    for n in notes {
        check(n.pitch <= 127, format!("pitch {} is above 127", n.pitch))?;
        check(
            (1..=127).contains(&n.velocity),
            format!("velocity {} is outside 1–127", n.velocity),
        )?;
        check(n.length >= 1, "length 0".to_string())?;
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PatternFile {
    index: usize,
    steps: Vec<StepFile>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StepFile {
    index: usize,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    active: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    notes: Vec<Note>,
    #[serde(skip_serializing_if = "Option::is_none")]
    locks: Option<CcFile>,
    #[serde(skip_serializing_if = "Option::is_none")]
    probability: Option<u8>,
}

impl StepFile {
    /// `None` for an empty step.
    fn new(index: usize, step: &Step) -> Option<StepFile> {
        (*step != Step::default()).then(|| StepFile {
            index,
            active: step.active,
            notes: step.notes.clone(),
            locks: CcFile::new(&step.locks),
            probability: step.probability,
        })
    }

    fn step(self) -> Result<Step, String> {
        check_notes(&self.notes)?;
        if let Some(p) = self.probability {
            check_probability(p)?;
        }
        Ok(Step {
            active: self.active,
            notes: self.notes,
            locks: self
                .locks
                .map(CcFile::values)
                .transpose()?
                .unwrap_or_default(),
            probability: self.probability,
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CcFile {
    #[serde(skip_serializing_if = "Option::is_none")]
    tune: Option<i16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    position: Option<i16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    density: Option<i16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    grain: Option<i16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    spray: Option<i16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    volume: Option<i16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pan_spray: Option<i16>,
}

impl CcFile {
    /// `None` if every value is unset.
    fn new(values: &CcValues) -> Option<CcFile> {
        let v = |cc: Cc| values[cc as usize];
        values.iter().any(Option::is_some).then(|| CcFile {
            tune: v(Cc::Tune),
            position: v(Cc::Position),
            density: v(Cc::Density),
            grain: v(Cc::Grain),
            spray: v(Cc::Spray),
            volume: v(Cc::Volume),
            pan_spray: v(Cc::PanSpray),
        })
    }

    fn values(self) -> Result<CcValues, String> {
        let mut values = CcValues::default();
        for (cc, value) in [
            (Cc::Tune, self.tune),
            (Cc::Position, self.position),
            (Cc::Density, self.density),
            (Cc::Grain, self.grain),
            (Cc::Spray, self.spray),
            (Cc::Volume, self.volume),
            (Cc::PanSpray, self.pan_spray),
        ] {
            if let Some(v) = value {
                check(
                    (0..=MAX_VALUE).contains(&v),
                    format!("{cc:?} {v} is outside 0–{MAX_VALUE}"),
                )?;
            }
            values[cc as usize] = value;
        }
        Ok(values)
    }
}

/// Holds back saves until changes pause for `quiet`, or `max_wait` after the first.
#[derive(Debug, Clone, Copy)]
pub struct Debounce {
    quiet: Duration,
    max_wait: Duration,
    /// (first unsaved change, latest change)
    pending: Option<(Instant, Instant)>,
}

impl Debounce {
    pub fn new(quiet: Duration, max_wait: Duration) -> Debounce {
        Debounce {
            quiet,
            max_wait,
            pending: None,
        }
    }

    pub fn changed(&mut self, now: Instant) {
        let first = self.pending.map_or(now, |(first, _)| first);
        self.pending = Some((first, now));
    }

    /// When the next save is due; `None` with nothing to save.
    pub fn due(&self) -> Option<Instant> {
        self.pending
            .map(|(first, latest)| (latest + self.quiet).min(first + self.max_wait))
    }

    pub fn saved(&mut self) {
        self.pending = None;
    }
}

/// Writes projects sent to it on its own thread, debounced.
pub struct Saver {
    tx: Sender<Project>,
    thread: JoinHandle<()>,
    errors: Receiver<String>,
}

impl Saver {
    pub fn spawn(path: PathBuf) -> Saver {
        Saver::spawn_with(path, QUIET, MAX_WAIT)
    }

    pub fn spawn_with(path: PathBuf, quiet: Duration, max_wait: Duration) -> Saver {
        let (tx, rx) = mpsc::channel::<Project>();
        let (error_tx, errors) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            let mut debounce = Debounce::new(quiet, max_wait);
            let mut latest = None;
            let save = |project: &Option<Project>, debounce: &mut Debounce| {
                if let Some(p) = project {
                    debounce.saved();
                    if let Err(e) = write(&path, p) {
                        let _ = error_tx.send(format!("{}: {e}", path.display()));
                    }
                }
            };
            loop {
                let received = match debounce.due() {
                    Some(due) => rx.recv_timeout(due.saturating_duration_since(Instant::now())),
                    None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                match received {
                    Ok(project) => {
                        latest = Some(project);
                        debounce.changed(Instant::now());
                    }
                    Err(RecvTimeoutError::Timeout) => save(&latest.take(), &mut debounce),
                    Err(RecvTimeoutError::Disconnected) => {
                        save(&latest.take(), &mut debounce);
                        return;
                    }
                }
            }
        });
        Saver { tx, thread, errors }
    }

    /// Each project sent replaces any not yet saved.
    pub fn sender(&self) -> Sender<Project> {
        self.tx.clone()
    }

    /// Errors since the last call.
    pub fn errors(&self) -> Vec<String> {
        self.errors.try_iter().collect()
    }

    /// Saves anything pending once every sender is dropped, and returns errors not yet collected.
    pub fn stop(self) -> Vec<String> {
        drop(self.tx);
        let _ = self.thread.join();
        self.errors.try_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("save-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// Every saved field away from its default on track 3.
    fn everything() -> Project {
        let mut project = Project::demo();
        project.bpm = 87;
        project.swing = 61;
        let t = &mut project.tracks[3];
        t.channel = 9;
        t.length = 64;
        t.step_length = StepLength::QuarterTriplet;
        t.scale = Scale::Blues;
        t.root = 11;
        t.pattern = 7;
        t.muted = true;
        t.probability = 0;
        t.last_entered = vec![Note::new(40, 1), Note::new(127, 127)];
        t.base[Cc::Tune as usize] = Some(0);
        t.base[Cc::Spray as usize] = Some(MAX_VALUE);
        t.patterns[7].steps[63] = Step {
            active: false,
            notes: vec![Note {
                pitch: 0,
                velocity: 64,
                length: 300,
            }],
            locks: [Some(1), None, Some(2), None, Some(3), Some(4), Some(5)],
            probability: Some(100),
        };
        t.patterns[0].steps[0].probability = Some(5);
        project
    }

    #[test]
    fn a_project_survives_saving_and_loading() {
        for project in [Project::default(), Project::demo(), everything()] {
            assert_eq!(from_toml(&to_toml(&project)), Ok(project));
        }
    }

    #[test]
    fn the_queued_pattern_is_not_saved() {
        let mut project = everything();
        project.tracks[3].queued = Some(2);
        project.tracks[5].queued = Some(1);
        let loaded = from_toml(&to_toml(&project)).unwrap();
        assert!(loaded.tracks.iter().all(|t| t.queued.is_none()));
        assert_eq!(loaded.tracks[5], Track::new(5));
    }

    #[test]
    fn a_new_project_saves_only_tempo_and_swing() {
        assert_eq!(to_toml(&Project::default()), "bpm = 120\nswing = 50\n");
    }

    #[test]
    fn only_what_differs_from_a_new_project_is_saved() {
        let mut project = Project::default();
        project.tracks[2].patterns[4].steps[9] = Step::with(vec![Note::new(62, 90)]);
        let text = to_toml(&project);
        assert_eq!(text.matches("index = ").count(), 3, "{text}");
        for absent in [
            "channel",
            "step_length",
            "scale",
            "root",
            "muted",
            "active",
            "locks",
            "base",
        ] {
            assert!(!text.contains(absent), "{absent} in {text}");
        }
        let mut project = Project::default();
        project.tracks[2].patterns[4].steps[9].active = true;
        let text = to_toml(&project);
        assert!(!text.contains("notes"), "{text}");
        project.tracks[2].patterns[4].steps[9] = Step {
            notes: vec![Note::new(62, 90)],
            ..Step::default()
        };
        assert!(to_toml(&project).contains("active = false"));
    }

    #[test]
    fn values_left_out_of_a_file_take_their_defaults() {
        let project = from_toml(
            "bpm = 100\nswing = 55\n\
             [[tracks]]\nindex = 6\nroot = 2\n\
             [[tracks.patterns]]\nindex = 1\n\
             [[tracks.patterns.steps]]\nindex = 3\nnotes = [{ pitch = 61, velocity = 80, length = 6 }]\n",
        )
        .unwrap();
        assert_eq!((project.bpm, project.swing), (100, 55));
        let mut expected = Track::new(6);
        expected.root = 2;
        expected.patterns[1].steps[3] = Step::with(vec![Note::new(61, 80)]);
        assert_eq!(project.tracks[6], expected);
        assert_eq!(project.tracks[0], Track::new(0));
    }

    #[test]
    fn out_of_range_values_and_unknown_fields_are_refused() {
        let track = |body: &str| format!("bpm = 120\nswing = 50\n[[tracks]]\nindex = 0\n{body}");
        let bad = [
            "bpm = 39\nswing = 50".to_string(),
            "bpm = 200\nswing = 50".to_string(),
            "bpm = 120\nswing = 76".to_string(),
            "bpm = 120\nswing = 49".to_string(),
            "bpm = 120".to_string(),
            "bpm = 120\nswing = 50\ntempo = 3".to_string(),
            "bpm = 120\nswing = 50\n[[tracks]]\nindex = 8".to_string(),
            track("port = 8"),
            track("channel = 16"),
            track("length = 0"),
            track("length = 65"),
            track("root = 12"),
            track("pattern = 8"),
            track("probability = 101"),
            track("step_length = \"whole\""),
            track("scale = \"ionian\""),
            track("colour = 3"),
            track("base = { tune = 16384 }"),
            track("base = { tune = -1 }"),
            track("base = { pitch = 1 }"),
            track("last_entered = [{ pitch = 128, velocity = 1, length = 6 }]"),
            track("last_entered = [{ pitch = 60, velocity = 0, length = 6 }]"),
            track("last_entered = [{ pitch = 60, velocity = 100, length = 0 }]"),
            track("last_entered = [{ pitch = 60, velocity = 100 }]"),
            track("[[tracks.patterns]]\nindex = 8\nsteps = []"),
            track("[[tracks.patterns]]\nindex = 0\n[[tracks.patterns.steps]]\nindex = 64"),
            track(
                "[[tracks.patterns]]\nindex = 0\n[[tracks.patterns.steps]]\nindex = 0\nprobability = 101",
            ),
            track(
                "[[tracks.patterns]]\nindex = 0\n[[tracks.patterns.steps]]\nindex = 0\nlocks = { grain = 99999 }",
            ),
        ];
        for text in bad {
            assert!(from_toml(&text).is_err(), "{text}");
        }
        assert_eq!(
            from_toml(&track("channel = 16")),
            Err("track 0: channel 16 is above 15".to_string())
        );
    }

    #[test]
    fn a_missing_file_loads_an_empty_project() {
        let dir = temp_dir("missing");
        assert_eq!(load(&dir.join("project.toml")), Ok(Project::default()));
    }

    #[test]
    fn a_bad_file_fails_to_load_naming_the_file_and_is_left_alone() {
        let dir = temp_dir("bad");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("project.toml");
        std::fs::write(&path, "bpm = \"fast\"").unwrap();
        assert!(load(&path).unwrap_err().contains("project.toml"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "bpm = \"fast\"");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn writing_creates_the_directory_replaces_the_file_and_leaves_no_temporary_file() {
        let dir = temp_dir("write");
        let path = dir.join("nested/project.toml");
        write(&path, &Project::demo()).unwrap();
        assert_eq!(load(&path), Ok(Project::demo()));
        write(&path, &everything()).unwrap();
        assert_eq!(load(&path), Ok(everything()));
        let names: Vec<_> = std::fs::read_dir(dir.join("nested"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec!["project.toml"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_default_path_is_under_xdg_data_home_or_else_home() {
        let path = |xdg: Option<&str>, home: Option<&str>| {
            data_path(xdg.map(Into::into), home.map(Into::into))
        };
        assert_eq!(
            path(Some("/data"), Some("/home/j")),
            Some(PathBuf::from("/data/launchpad-sequencer/project.toml"))
        );
        assert_eq!(
            path(None, Some("/home/j")),
            Some(PathBuf::from(
                "/home/j/.local/share/launchpad-sequencer/project.toml"
            ))
        );
        assert_eq!(path(Some(""), Some("/home/j")), path(None, Some("/home/j")));
        assert_eq!(path(None, None), None);
    }

    #[test]
    fn a_save_is_due_after_a_quiet_second_or_five_seconds_after_the_first_change() {
        let s = Duration::from_secs;
        let t0 = Instant::now();
        let mut d = Debounce::new(QUIET, MAX_WAIT);
        assert_eq!(d.due(), None);
        d.changed(t0);
        assert_eq!(d.due(), Some(t0 + s(1)));
        d.changed(t0 + Duration::from_millis(500));
        assert_eq!(d.due(), Some(t0 + Duration::from_millis(1500)));
        for i in 1..=9 {
            d.changed(t0 + Duration::from_millis(500 * i));
        }
        assert_eq!(d.due(), Some(t0 + s(5)), "changing nonstop");
        d.saved();
        assert_eq!(d.due(), None);
        d.changed(t0 + s(6));
        assert_eq!(d.due(), Some(t0 + s(7)), "a fresh wait after a save");
    }

    #[test]
    fn the_saver_writes_the_latest_project_once_changes_pause() {
        let dir = temp_dir("saver");
        let path = dir.join("project.toml");
        let ms = Duration::from_millis;
        let saver = Saver::spawn_with(path.clone(), ms(50), ms(1000));
        let tx = saver.sender();
        tx.send(Project::default()).unwrap();
        tx.send(Project::demo()).unwrap();
        std::thread::sleep(ms(20));
        assert!(!path.exists(), "still waiting");
        std::thread::sleep(ms(150));
        assert_eq!(load(&path), Ok(Project::demo()));
        tx.send(everything()).unwrap();
        drop(tx);
        assert_eq!(saver.stop(), Vec::<String>::new());
        assert_eq!(load(&path), Ok(everything()), "pending saved on stop");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_saver_reports_write_errors() {
        let dir = temp_dir("saver-error");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("file"), "").unwrap();
        let saver = Saver::spawn(dir.join("file/project.toml"));
        saver.sender().send(Project::demo()).unwrap();
        let errors = saver.stop();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("file/project.toml"), "{errors:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
