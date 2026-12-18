use super::{
    config::atomic_write_file,
    events::{AppState, MockEqBand, MockSetting},
};
use crate::audio::ReplayGain;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Preferences {
    version: u32,
    pub volume: u8,
    pub mouse: bool,
    pub theme: String,
    themes: BTreeMap<String, Palette>,
    pub output: Output,
    dsp: Dsp,
    presets: BTreeMap<String, toml::Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub(crate) enum Swatch {
    Rgb([u8; 3]),
    Default(String),
}
pub(crate) type Palette = BTreeMap<String, Swatch>;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Output {
    backend: String,
    follow_default: bool,
    strict: bool,
    device_id: String,
    display_hint: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Dsp {
    replay_gain: ReplayGain,
    preamp_db: f64,
    eq_enabled: bool,
    preset: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Band {
    hz: f64,
    q: f64,
    gain_db: f64,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            version: 1,
            volume: 50,
            mouse: false,
            theme: "terminal".into(),
            themes: BTreeMap::new(),
            output: Output::default(),
            dsp: Dsp::default(),
            presets: BTreeMap::new(),
        }
    }
}
impl Default for Output {
    fn default() -> Self {
        Self {
            backend: "shared".into(),
            follow_default: true,
            strict: false,
            device_id: String::new(),
            display_hint: String::new(),
        }
    }
}
impl Default for Dsp {
    fn default() -> Self {
        Self {
            replay_gain: ReplayGain::Off,
            preamp_db: 0.0,
            eq_enabled: false,
            preset: "Flat".into(),
        }
    }
}

impl Output {
    pub fn device(&self) -> &str {
        if self.follow_default {
            "default"
        } else {
            &self.device_id
        }
    }
    pub fn pin(&mut self, id: String, hint: String) {
        self.follow_default = id == "default";
        self.device_id = id;
        self.display_hint = hint;
    }
    pub fn shared(&self) -> io::Result<()> {
        if self.strict || self.backend != "shared" {
            return Err(io::Error::other(
                "Configured output requires exclusive playback. Shared output disabled.",
            ));
        }
        Ok(())
    }
}

fn bands(value: &toml::Value) -> Option<Vec<MockEqBand>> {
    let raw: [Band; 10] = value.clone().try_into().ok()?;
    raw.into_iter()
        .enumerate()
        .map(|(i, b)| {
            if !(20.0..=172800.0).contains(&b.hz)
                || !(0.1..=10.0).contains(&b.q)
                || !(-12.0..=12.0).contains(&b.gain_db)
            {
                return None;
            }
            Some(MockEqBand {
                index: i as u8 + 1,
                hz: b.hz.round() as u32,
                q_tenths: (b.q * 10.0).round() as u16,
                gain_db: b.gain_db.round() as i8,
            })
        })
        .collect()
}

impl Preferences {
    fn validate(&self) -> io::Result<()> {
        if self.version != 1
            || self.volume > 100
            || !(matches!(self.theme.as_str(), "terminal" | "amber")
                || self.themes.contains_key(&self.theme))
            || self.themes.iter().any(|(name, colors)| {
                name.trim().is_empty()
                    || name.chars().any(char::is_control)
                    || colors.iter().any(|(key, c)| {
                        !matches!(
                            key.as_str(),
                            "accent" | "selected" | "subdued" | "error" | "text" | "background"
                        ) || matches!(c,Swatch::Default(v) if v!="terminal")
                    })
            })
            || !matches!(self.output.backend.as_str(), "shared" | "exclusive")
            || (!self.output.follow_default
                && (self.output.device_id.trim().is_empty() || self.output.device_id == "default"))
            || self.output.device_id.chars().any(char::is_control)
            || !(-24.0..=12.0).contains(&self.dsp.preamp_db)
        {
            return Err(io::Error::other("Unsupported or invalid preferences"));
        }
        Ok(())
    }

    pub(crate) fn replay(&self) -> (ReplayGain, f64) {
        (self.dsp.replay_gain, self.dsp.preamp_db)
    }

    pub fn apply(&self, state: &mut AppState) {
        state.volume = self.volume;
        state.mouse_enabled = self.mouse;
        state.settings[0].value = self.theme.clone();
        state.themes.clone_from(&self.themes);
        state.themes.entry("terminal".into()).or_default();
        state
            .themes
            .entry("amber".into())
            .or_insert_with(|| BTreeMap::from([("accent".into(), Swatch::Rgb([255, 180, 64]))]));
        state.settings[1].value = if self.mouse { "On" } else { "Off" }.into();
        (state.replay_gain, state.preamp_db) = self.replay();
        if let Some(row) = state.settings.iter_mut().find(|s| s.key == "ReplayGain") {
            row.value = format!("{:?}", state.replay_gain);
        }
        state
            .eq_presets
            .insert("Flat".into(), state.eq_bands.clone());
        for (name, value) in &self.presets {
            if !name.trim().is_empty()
                && !name.chars().any(char::is_control)
                && name != "Flat"
                && let Some(plan) = bands(value)
            {
                state.eq_presets.insert(name.clone(), plan);
            } else {
                warn(state, "Invalid EQ preset disabled".into());
            }
        }
        if let Some(plan) = state.eq_presets.get(&self.dsp.preset) {
            state.eq_bands.clone_from(plan);
            state.eq_preset.clone_from(&self.dsp.preset);
        } else {
            warn(state, "Selected preset unavailable. Using Flat.".into());
        }
    }

    pub fn update(&mut self, ui: Ui) -> io::Result<()> {
        self.volume = ui.volume;
        self.mouse = ui.mouse;
        self.theme = ui.theme;
        self.dsp.preset = ui.preset;
        self.dsp.replay_gain = ui.replay_gain;
        if let Some(plan) = ui.bands
            && self.presets.get(&self.dsp.preset).and_then(bands).as_ref() != Some(&plan)
        {
            let bands = plan
                .into_iter()
                .map(|b| Band {
                    hz: b.hz.into(),
                    q: f64::from(b.q_tenths) / 10.0,
                    gain_db: b.gain_db.into(),
                })
                .collect::<Vec<_>>();
            self.presets.insert(
                self.dsp.preset.clone(),
                toml::Value::try_from(bands).map_err(io::Error::other)?,
            );
        }
        self.validate()
    }
}

pub fn warn(state: &mut AppState, message: String) {
    state.status_notice = Some(message.clone());
    if let Some(row) = state.settings.iter_mut().find(|s| s.key == "Preferences") {
        row.value = message;
    } else {
        state.settings.push(MockSetting {
            key: "Preferences",
            value: message,
        });
    }
    state.dirty = true;
}

pub(crate) struct Ui {
    replay_gain: ReplayGain,
    volume: u8,
    mouse: bool,
    theme: String,
    preset: String,
    bands: Option<Vec<MockEqBand>>,
}
impl Ui {
    pub fn capture(state: &AppState) -> Self {
        Self {
            volume: state.volume,
            replay_gain: state.replay_gain,
            mouse: state.mouse_enabled,
            theme: state.settings[0].value.clone(),
            preset: state.eq_preset.clone(),
            bands: (state.eq_preset == "Custom").then(|| state.eq_bands.clone()),
        }
    }
}

pub(crate) struct File {
    path: PathBuf,
    original: Option<Vec<u8>>,
    pub prefs: Preferences,
}

fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    match fs::File::open(path) {
        Ok(file) => file.take(262145).read_to_end(&mut bytes)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if bytes.len() > 262144 {
        return Err(io::Error::other("Preferences exceed 256 KiB"));
    }
    Ok(Some(bytes))
}
impl File {
    pub fn open(path: PathBuf) -> io::Result<Self> {
        let original = read(&path)?;
        let prefs: Preferences = if let Some(bytes) = &original {
            let text = std::str::from_utf8(bytes).map_err(io::Error::other)?;
            let doc = toml::from_str::<toml::Table>(text)
                .map_err(|_| io::Error::other("Malformed config.toml"))?;
            if doc
                .get("version")
                .and_then(toml::Value::as_integer)
                .is_some_and(|v| v > 1)
            {
                return Err(io::Error::other("Newer config.toml version"));
            }
            doc.try_into()
                .map_err(|_| io::Error::other("Invalid config.toml settings"))?
        } else {
            let mut defaults = Preferences::default();
            let id = crate::audio::shared::saved_device(&path.with_file_name("shared-output.txt"))?;
            defaults.output.pin(id, String::new());
            defaults
        };
        prefs.validate()?;
        Ok(Self {
            path,
            original,
            prefs,
        })
    }

    pub fn save(&mut self) -> io::Result<()> {
        self.prefs.validate()?;
        let bytes = toml::to_string_pretty(&self.prefs)
            .map_err(io::Error::other)?
            .into_bytes();
        if bytes.len() > 262144 {
            return Err(io::Error::other("Preferences exceed 256 KiB"));
        }
        if read(&self.path)? != self.original {
            return Err(io::Error::other("config.toml changed outside TermFi"));
        }
        if let Some(old) = &self.original {
            atomic_write_file(&self.path.with_extension("toml.bak"), old)
                .map_err(io::Error::other)?;
        }
        atomic_write_file(&self.path, &bytes).map_err(io::Error::other)?;
        self.original = Some(bytes);
        Ok(())
    }
}
