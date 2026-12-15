//! The identity a desktop banner carries back when the user clicks it.

use serde::{Deserialize, Serialize};

/// What a clicked banner should select and acknowledge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    pub notification_id: String,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub surface_id: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
}

/// The id encoding used by the macOS/Windows desktop click channels and tests;
/// Linux routes the live `Route` in its `notify-send --wait` listener.
#[allow(dead_code)]
impl Route {
    /// The text used as a `UNNotificationRequest` identifier, so the macOS side
    /// needs no userInfo dictionary to route a click.
    pub fn encode(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// None for anything that is not a route this window wrote.
    pub fn decode(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_full_route_then_it_round_trips() {
        let route = Route {
            notification_id: "ntf_1".into(),
            workspace_id: Some("ws_1".into()),
            surface_id: Some("srf_1".into()),
            agent_id: Some("agt_1".into()),
        };
        assert_eq!(Route::decode(&route.encode()), Some(route));
    }

    #[test]
    fn given_only_a_notification_when_decoded_then_the_ids_are_absent() {
        let route = Route {
            notification_id: "ntf_1".into(),
            workspace_id: None,
            surface_id: None,
            agent_id: None,
        };
        let decoded = Route::decode(&route.encode()).expect("a route");
        assert_eq!(decoded.notification_id, "ntf_1");
        assert_eq!(decoded.workspace_id, None);
        assert_eq!(decoded.surface_id, None);
        assert_eq!(decoded.agent_id, None);
    }

    #[test]
    fn given_text_from_another_source_then_decoding_declines() {
        assert_eq!(Route::decode(""), None);
        assert_eq!(Route::decode("nonsense"), None);
        assert_eq!(Route::decode("{}"), None);
    }
}
