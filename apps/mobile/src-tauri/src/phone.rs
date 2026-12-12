//! The phone's side of biometric unlock ([`crate::biometric_unlock::Device`]): the Kotlin plugin
//! `BiometricPlugin` (sensor, Keystore key, prompt) on Android. Elsewhere (a host build, the tests)
//! there is no sensor, so biometric unlock is never offered.

use serde_json::json;
use zeroize::Zeroizing;

use crate::biometric::{Sealed, Sensor};
use crate::biometric_unlock::{Device, DeviceState, PromptTexts, Prompted};

/// What a build without the plugin says when asked to prompt.
const NO_SENSOR: &str = "this build has no biometric sensor";

/// The phone's biometric side.
pub struct PhoneDevice {
    #[cfg(target_os = "android")]
    plugin: Option<tauri::plugin::PluginHandle<tauri::Wry>>,
}

impl PhoneDevice {
    /// No sensor.
    pub const fn none() -> Self {
        Self {
            #[cfg(target_os = "android")]
            plugin: None,
        }
    }

    /// The Kotlin plugin.
    #[cfg(target_os = "android")]
    pub const fn plugin(handle: tauri::plugin::PluginHandle<tauri::Wry>) -> Self {
        Self {
            plugin: Some(handle),
        }
    }

    /// Run the plugin's `command` with `args`, if there is a plugin.
    #[cfg(target_os = "android")]
    async fn run<T: serde::de::DeserializeOwned>(
        &self,
        command: &str,
        args: serde_json::Value,
    ) -> Option<Result<T, String>> {
        let p = self.plugin.as_ref()?;
        Some(
            p.run_mobile_plugin_async(command, args)
                .await
                .map_err(|e| e.to_string()),
        )
    }

    /// No plugin in this build.
    #[cfg(not(target_os = "android"))]
    #[allow(clippy::unused_self)]
    fn run<T>(
        &self,
        _command: &str,
        _args: serde_json::Value,
    ) -> std::future::Ready<Option<Result<T, String>>> {
        std::future::ready(None)
    }
}

impl Device for PhoneDevice {
    async fn state(&self) -> Result<DeviceState, String> {
        self.run("status", json!({}))
            .await
            .unwrap_or(Ok(DeviceState {
                sensor: Sensor::Unavailable,
                has_key: false,
                boot_count: None,
            }))
    }

    async fn seal(&self, secret: &str, texts: &PromptTexts) -> Result<Prompted<Sealed>, String> {
        let args = json!({ "secret": secret, "title": texts.title, "cancel": texts.cancel });
        self.run("seal", args)
            .await
            .unwrap_or_else(|| Err(NO_SENSOR.into()))
    }

    async fn open(
        &self,
        sealed: &Sealed,
        failures_left: u32,
        texts: &PromptTexts,
    ) -> Result<Prompted<Zeroizing<String>>, String> {
        let args = json!({
            "iv": sealed.iv,
            "data": sealed.data,
            "failuresLeft": failures_left,
            "title": texts.title,
            "cancel": texts.cancel,
        });
        let opened: Result<Prompted<String>, String> = self
            .run("open", args)
            .await
            .unwrap_or_else(|| Err(NO_SENSOR.into()));
        opened.map(|p| p.map(Zeroizing::new))
    }

    async fn forget(&self) -> Result<(), String> {
        let done: Option<Result<serde_json::Value, String>> = self.run("forget", json!({})).await;
        done.unwrap_or(Ok(serde_json::Value::Null)).map(drop)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::biometric_unlock::Prompted;

    #[tokio::test]
    async fn a_build_without_the_plugin_offers_nothing() {
        let d = PhoneDevice::none();
        let s = d.state().await.unwrap();
        assert_eq!(s.sensor, Sensor::Unavailable);
        assert!(!s.has_key);
        let texts = PromptTexts {
            title: "t".into(),
            cancel: "c".into(),
        };
        assert!(d.seal("secret", &texts).await.is_err());
        d.forget().await.unwrap();
    }

    #[test]
    fn the_plugin_s_answers_read_as_prompt_endings() {
        // What BiometricPlugin.kt resolves with.
        let done: Prompted<Sealed> = serde_json::from_str(
            r#"{"outcome":"done","failures":1,"value":{"iv":"aXY=","data":"ZA=="}}"#,
        )
        .unwrap();
        assert!(matches!(done, Prompted::Done { failures: 1, value } if value.iv == "aXY="));
        let opened: Prompted<String> =
            serde_json::from_str(r#"{"outcome":"done","failures":0,"value":"pw"}"#).unwrap();
        assert!(matches!(opened, Prompted::Done { value, .. } if value == "pw"));
        for (text, ok) in [
            (r#"{"outcome":"cancelled","failures":2}"#, "cancelled"),
            (r#"{"outcome":"too_many","failures":3}"#, "too_many"),
            (
                r#"{"outcome":"lockout","failures":0,"message":"locked"}"#,
                "lockout",
            ),
            (r#"{"outcome":"invalidated","failures":0}"#, "invalidated"),
            (
                r#"{"outcome":"failed","failures":0,"message":"no"}"#,
                "failed",
            ),
        ] {
            let p: Prompted<String> = serde_json::from_str(text).unwrap();
            let name = match p {
                Prompted::Cancelled { failures: 2 } => "cancelled",
                Prompted::TooMany { failures: 3 } => "too_many",
                Prompted::Lockout { .. } => "lockout",
                Prompted::Invalidated => "invalidated",
                Prompted::Failed { message, .. } if message == "no" => "failed",
                _ => "other",
            };
            assert_eq!(name, ok, "{text}");
        }
        let state: DeviceState =
            serde_json::from_str(r#"{"sensor":"none_enrolled","has_key":true}"#).unwrap();
        assert_eq!(state.sensor, Sensor::NoneEnrolled);
        assert!(state.has_key);
        assert_eq!(state.boot_count, None, "an older plugin says none");
        let state: DeviceState =
            serde_json::from_str(r#"{"sensor":"strong","has_key":false,"boot_count":42}"#).unwrap();
        assert_eq!(state.boot_count, Some(42));
    }
}
