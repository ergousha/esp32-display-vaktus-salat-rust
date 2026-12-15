//! Persists the compact cloud [`PrayerPack`] blob (~2.4 KB for 32 days) to
//! NVS flash (`namaz/days`) so a reboot shows the dashboard immediately without
//! waiting for AWS IoT.

use esp_idf_svc::nvs::{EspNvs, NvsDefault};

use crate::prayer::PrayerPack;

const NAMESPACE: &str = "namaz";
const KEY: &str = "days";

/// Loads the cached [`PrayerPack`], if any. Returns `None` on a missing,
/// legacy, or corrupt blob so the caller requests a fresh pack from the cloud.
pub fn load(nvs: &EspNvs<NvsDefault>) -> Option<PrayerPack> {
    let len = match nvs.blob_len(KEY) {
        Ok(Some(len)) => len,
        _ => return None,
    };
    let mut buf = vec![0u8; len];
    let pack: PrayerPack = match nvs.get_blob(KEY, &mut buf) {
        Ok(Some(bytes)) => serde_json::from_slice(bytes).ok()?,
        _ => return None,
    };
    pack.is_valid_data().then_some(pack)
}

pub fn save(nvs: &EspNvs<NvsDefault>, pack: &PrayerPack) {
    match serde_json::to_vec(pack) {
        Ok(bytes) => {
            if let Err(e) = nvs.set_blob(KEY, &bytes) {
                log::warn!("Failed to cache prayer pack to NVS: {e:?}");
            }
        }
        Err(e) => log::warn!("Failed to serialize prayer pack for caching: {e:?}"),
    }
}

pub fn open(nvs: esp_idf_svc::nvs::EspDefaultNvsPartition) -> anyhow::Result<EspNvs<NvsDefault>> {
    Ok(EspNvs::new(nvs, NAMESPACE, true)?)
}
