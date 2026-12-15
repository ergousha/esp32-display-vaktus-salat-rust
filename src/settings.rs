//! Persists the user's UI settings (language + header date mode) and offline
//! `local_dirty` shadow-sync flags to NVS flash so they survive reboots.

use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};

use namaz_vakti_logic::cloud::{DateMode, LocalDirty};
use namaz_vakti_logic::language::Language;

const NAMESPACE: &str = "settings";
const KEY_LANG: &str = "lang";
const KEY_DATEMODE: &str = "datemode";
const KEY_DIRTY: &str = "dirty";

/// The persisted UI settings, loaded once at boot and updated from the settings
/// screen or remote `vaktus` shadow deltas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub language: Language,
    pub date_mode: DateMode,
}

impl Default for Settings {
    /// Türkçe + Miladi — the firmware's historical defaults, used when nothing
    /// is stored yet.
    fn default() -> Self {
        Settings {
            language: Language::default(),
            date_mode: DateMode::Miladi,
        }
    }
}

/// Opens (creating if needed) the `settings` NVS namespace.
pub fn open(nvs: EspDefaultNvsPartition) -> anyhow::Result<EspNvs<NvsDefault>> {
    Ok(EspNvs::new(nvs, NAMESPACE, true)?)
}

/// Loads the saved settings, falling back to [`Settings::default`] for any
/// missing/unreadable value.
pub fn load(nvs: &EspNvs<NvsDefault>) -> Settings {
    let defaults = Settings::default();
    Settings {
        language: read_u8(nvs, KEY_LANG)
            .map(Language::from_u8)
            .unwrap_or(defaults.language),
        date_mode: read_u8(nvs, KEY_DATEMODE)
            .map(DateMode::from_u8)
            .unwrap_or(defaults.date_mode),
    }
}

/// Persists the chosen language (single byte).
pub fn save_language(nvs: &EspNvs<NvsDefault>, language: Language) {
    if let Err(e) = nvs.set_u8(KEY_LANG, language.to_u8()) {
        log::warn!("Failed to persist language to NVS: {e:?}");
    }
}

/// Persists the chosen header date mode (single byte).
pub fn save_date_mode(nvs: &EspNvs<NvsDefault>, date_mode: DateMode) {
    if let Err(e) = nvs.set_u8(KEY_DATEMODE, date_mode.to_u8()) {
        log::warn!("Failed to persist date mode to NVS: {e:?}");
    }
}

/// Loads the bitmask of config fields modified locally on-device that still
/// need to clear any stale `desired.config.<field>` on AWS IoT.
pub fn load_dirty(nvs: &EspNvs<NvsDefault>) -> LocalDirty {
    read_u8(nvs, KEY_DIRTY)
        .map(LocalDirty::from_u8)
        .unwrap_or_default()
}

/// Persists the `local_dirty` bitmask (single byte).
pub fn save_dirty(nvs: &EspNvs<NvsDefault>, dirty: LocalDirty) {
    if let Err(e) = nvs.set_u8(KEY_DIRTY, dirty.to_u8()) {
        log::warn!("Failed to persist local_dirty to NVS: {e:?}");
    }
}

/// Merges `added` into the stored `local_dirty` flags and returns the merged set.
pub fn mark_dirty(nvs: &EspNvs<NvsDefault>, added: LocalDirty) -> LocalDirty {
    let merged = load_dirty(nvs).merge(added);
    save_dirty(nvs, merged);
    merged
}

/// Clears all `local_dirty` flags once the shadow update has been sent.
pub fn clear_dirty(nvs: &EspNvs<NvsDefault>) {
    save_dirty(nvs, LocalDirty::default());
}

fn read_u8(nvs: &EspNvs<NvsDefault>, key: &str) -> Option<u8> {
    nvs.get_u8(key).ok().flatten()
}
