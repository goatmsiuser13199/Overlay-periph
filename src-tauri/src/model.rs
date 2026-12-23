use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub percent: Option<u8>,
    pub charging: bool,
    pub full: bool,
    pub detail: Option<String>,
    pub stale: bool,
}

fn default_battery_icon() -> bool {
    true
}

fn default_launch_at_startup() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub placement: String,
    #[serde(default = "default_battery_icon")]
    pub battery_icon: bool,
    #[serde(default = "default_launch_at_startup")]
    pub launch_at_startup: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            placement: "taskbar".into(),
            battery_icon: true,
            launch_at_startup: true,
        }
    }
}

impl Settings {
    pub fn normalized(mut self) -> Self {
        if self.placement != "start" && self.placement != "taskbar" {
            self.placement = "taskbar".into();
        }
        self
    }
}
