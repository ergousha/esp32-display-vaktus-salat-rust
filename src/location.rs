//! Hardware-facing half of the location feature: NVS persistence of the user's
//! confirmed [`SelectedLocation`] and re-exports of the pure cloud search models.
//!
//! Location search is performed exclusively over AWS IoT Core (Basic Ingest
//! `$aws/rules/vaktus_location/<thing>` → `cmd/<thing>/location`); no external
//! HTTPS requests are made from the device.

use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};

pub use namaz_vakti_logic::location::{
    LocationItem, LocationLevel, LocationSearchResponse, SelectedLocation,
};

const NAMESPACE: &str = "location";
const KEY: &str = "selected";

/// Opens (creating if needed) the `location` NVS namespace.
pub fn open(nvs: EspDefaultNvsPartition) -> anyhow::Result<EspNvs<NvsDefault>> {
    Ok(EspNvs::new(nvs, NAMESPACE, true)?)
}

/// Loads the saved selection, falling back to [`SelectedLocation::default`]
/// (Haarlem) when nothing is stored, the blob is unreadable/corrupt, or the
/// stored record has an invalid district id.
pub fn load(nvs: &EspNvs<NvsDefault>) -> SelectedLocation {
    let len = match nvs.blob_len(KEY) {
        Ok(Some(len)) => len,
        _ => return SelectedLocation::default(),
    };
    let mut buf = vec![0u8; len];
    let selected: Option<SelectedLocation> = match nvs.get_blob(KEY, &mut buf) {
        Ok(Some(bytes)) => serde_json::from_slice(bytes).ok(),
        _ => None,
    };
    match selected {
        Some(sel) if sel.is_valid() => sel,
        _ => SelectedLocation::default(),
    }
}

/// Persists the given selection. Logs and swallows write errors.
pub fn save(nvs: &EspNvs<NvsDefault>, selected: &SelectedLocation) {
    match serde_json::to_vec(selected) {
        Ok(bytes) => {
            if let Err(e) = nvs.set_blob(KEY, &bytes) {
                log::warn!("Failed to persist location to NVS: {e:?}");
            }
        }
        Err(e) => log::warn!("Failed to serialize location: {e:?}"),
    }
}
