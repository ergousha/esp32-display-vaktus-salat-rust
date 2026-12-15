//! Pure, host-testable models for cloud-backed location search and persisted
//! location selection (country → city → district).
//!
//! Filtering/normalization lives exclusively in the cloud Lambda (tested against
//! the shared `testdata/location_search_cases.json` fixture) so there is a
//! single source of truth and the device never downloads unbounded lists.

use serde::{Deserialize, Serialize};

/// Hierarchy level for a cloud location search request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LocationLevel {
    Countries,
    Cities,
    Districts,
}

/// Request published by the device to `$aws/rules/vaktus_location/<thing>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocationSearchRequest {
    /// Monotonically increasing request identifier per boot so stale replies
    /// are ignored.
    pub req: u32,
    pub level: LocationLevel,
    /// Empty string for [`LocationLevel::Countries`], otherwise numeric parent id.
    pub parent: String,
    /// Search query (up to 24 characters).
    pub q: String,
    /// Maximum number of matches to return (1..=7).
    pub limit: u8,
}

/// One `[id, name]` match returned inside [`LocationSearchResponse::items`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocationItem(pub String, pub String);

impl LocationItem {
    pub fn id(&self) -> &str {
        self.0.trim()
    }

    pub fn display_name(&self) -> &str {
        self.1.trim()
    }
}

/// Response published by the cloud on `cmd/<thing>/location` (`retain=false`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocationSearchResponse {
    pub req: u32,
    #[serde(default)]
    pub items: Vec<LocationItem>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Validates a numeric Ezan Vakti identifier (`^[0-9]{1,8}$`).
pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 8 && id.bytes().all(|b| b.is_ascii_digit())
}

/// A fully-resolved location the user confirmed, persisted to NVS (as a
/// `serde_json` blob) and synchronized via the `vaktus` Device Shadow. The
/// `district_id` is the canonical `/vakitler/{id}` key used for every prayer
/// request; the names are kept for on-screen display without a re-fetch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectedLocation {
    pub country_id: String,
    pub country_name: String,
    pub city_id: String,
    pub city_name: String,
    pub district_id: String,
    pub district_name: String,
}

impl SelectedLocation {
    /// The Haarlem, Netherlands selection the firmware historically hard-coded
    /// (`ILCE_ID = 13877`). Used as the default when nothing is persisted yet so
    /// a fresh device behaves consistently.
    pub fn default_haarlem() -> Self {
        Self {
            country_id: "4".to_string(),
            country_name: "HOLLANDA".to_string(),
            city_id: "721".to_string(),
            city_name: "HOLLANDA".to_string(),
            district_id: "13877".to_string(),
            district_name: "HAARLEM".to_string(),
        }
    }

    /// The label shown in the dashboard header — the most specific (district)
    /// name, upper-cased to match the header's existing mono styling.
    pub fn header_label(&self) -> String {
        self.district_name.trim().to_uppercase()
    }

    /// A selection is usable for prayer requests if it carries a valid numeric
    /// `district_id`.
    pub fn is_valid(&self) -> bool {
        is_valid_id(self.district_id.trim())
    }

    /// Strict validation used when accepting a remote shadow `desired` update:
    /// all three numeric IDs match `^[0-9]{1,8}$` and all display names are
    /// non-empty.
    pub fn is_fully_valid(&self) -> bool {
        is_valid_id(self.country_id.trim())
            && is_valid_id(self.city_id.trim())
            && is_valid_id(self.district_id.trim())
            && !self.country_name.trim().is_empty()
            && !self.city_name.trim().is_empty()
            && !self.district_name.trim().is_empty()
    }
}

impl Default for SelectedLocation {
    fn default() -> Self {
        Self::default_haarlem()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn location_search_request_and_response_wire_format() {
        let req = LocationSearchRequest {
            req: 3,
            level: LocationLevel::Districts,
            parent: "721".into(),
            q: "haar".into(),
            limit: 7,
        };
        let v: serde_json::Value = serde_json::to_value(&req).unwrap();
        assert_eq!(v["req"], 3);
        assert_eq!(v["level"], "districts");
        assert_eq!(v["parent"], "721");
        assert_eq!(v["q"], "haar");
        assert_eq!(v["limit"], 7);

        let resp_json = r#"{"req":3,"items":[["13877","HAARLEM "]],"truncated":false}"#;
        let resp: LocationSearchResponse = serde_json::from_str(resp_json).unwrap();
        assert_eq!(resp.req, 3);
        assert!(!resp.truncated);
        assert!(resp.error.is_none());
        assert_eq!(resp.items.len(), 1);
        assert_eq!(resp.items[0].id(), "13877");
        assert_eq!(resp.items[0].display_name(), "HAARLEM");

        let err_json = r#"{"req":4,"error":"upstream_unavailable"}"#;
        let err: LocationSearchResponse = serde_json::from_str(err_json).unwrap();
        assert_eq!(err.req, 4);
        assert!(err.items.is_empty());
        assert_eq!(err.error.as_deref(), Some("upstream_unavailable"));
    }

    #[test]
    fn valid_id_rules() {
        assert!(is_valid_id("4"));
        assert!(is_valid_id("13877"));
        assert!(is_valid_id("12345678"));
        assert!(!is_valid_id(""));
        assert!(!is_valid_id("123456789"));
        assert!(!is_valid_id("13a77"));
        assert!(!is_valid_id("../1"));
    }

    #[test]
    fn selected_location_round_trips_through_serde_json() {
        let sel = SelectedLocation::default_haarlem();
        let json = serde_json::to_string(&sel).unwrap();
        let back: SelectedLocation = serde_json::from_str(&json).unwrap();
        assert_eq!(back, sel);
        assert_eq!(back.district_id, "13877");
        assert!(back.is_fully_valid());
    }

    #[test]
    fn default_matches_the_legacy_hardcoded_haarlem_district() {
        let sel = SelectedLocation::default();
        assert_eq!(sel.district_id, "13877");
        assert_eq!(sel.header_label(), "HAARLEM");
        assert!(sel.is_valid());
        assert!(sel.is_fully_valid());
    }

    #[test]
    fn blank_or_non_numeric_district_id_is_invalid() {
        let blank = SelectedLocation {
            district_id: "  ".to_string(),
            ..SelectedLocation::default()
        };
        assert!(!blank.is_valid());
        assert!(!blank.is_fully_valid());

        let bad = SelectedLocation {
            district_id: "abc".to_string(),
            ..SelectedLocation::default()
        };
        assert!(!bad.is_valid());
        assert!(!bad.is_fully_valid());
    }
}
