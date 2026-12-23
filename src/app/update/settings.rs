use iced::Task;

use crate::app::AppState;
use crate::message::{Message, SettingsMsg, TlsOption};
use crate::services::http::TlsPin;

const MIN_ZOOM: f64 = 0.5;
const MAX_ZOOM: f64 = 2.0;

pub(super) fn handle(state: &mut AppState, msg: SettingsMsg) -> Task<Message> {
    match msg {
        SettingsMsg::PageSelected(page) => state.settings_page = Some(page),
        SettingsMsg::Closed => state.settings_page = None,
        SettingsMsg::ThemeChanged(idx) => {
            state.theme_idx = idx;
            crate::ui::theme::Palette::set_theme_idx(idx);
            for tab in &mut state.tabs.tabs {
                tab.sync_editor_themes();
            }
        }
        SettingsMsg::FontPresetChanged(preset) => {
            state.font_preset = preset;
            crate::ui::theme::set_font_preset(preset);
            for tab in &mut state.tabs.tabs {
                tab.sync_editor_fonts();
            }
        }
        SettingsMsg::LayoutDirectionToggled => state.horizontal_layout = !state.horizontal_layout,
        SettingsMsg::ZoomSelected(scale) => state.ui_scale = scale.clamp(MIN_ZOOM, MAX_ZOOM),
        SettingsMsg::DefaultTimeoutChanged(v) => {
            state.default_timeout_ms = v.trim().parse().unwrap_or(0);
            state.default_timeout_text = v;
        }
        SettingsMsg::GitNameChanged(name) => state.git_user_name = name,
        SettingsMsg::GitEmailChanged(email) => state.git_user_email = email,
        SettingsMsg::GlobalPreRequestScriptEdited(action) => state.global_pre_request_editor.perform(action),
        SettingsMsg::GlobalTestScriptEdited(action) => state.global_test_editor.perform(action),
        SettingsMsg::TlsOptionToggled(option) => toggle_tls(state, option),
        SettingsMsg::ProxyModeChanged(mode) => edit_proxy(state, |proxy| proxy.mode = mode),
        SettingsMsg::ProxyProtocolChanged(protocol) => {
            edit_proxy(state, |proxy| proxy.protocol = protocol);
        }
        SettingsMsg::ProxyHostnameChanged(hostname) => {
            edit_proxy(state, |proxy| proxy.hostname = hostname);
        }
        SettingsMsg::ProxyPortChanged(port) => edit_proxy(state, |proxy| proxy.port = port),
        SettingsMsg::ProxyAuthToggled => {
            edit_proxy(state, |proxy| proxy.auth_enabled = !proxy.auth_enabled);
        }
        SettingsMsg::ProxyUsernameChanged(username) => {
            edit_proxy(state, |proxy| proxy.username = username);
        }
        SettingsMsg::ProxyPasswordChanged(password) => {
            edit_proxy(state, |proxy| proxy.password = password);
        }
        SettingsMsg::ProxyBypassChanged(bypass) => {
            edit_proxy(state, |proxy| proxy.bypass_proxy = bypass);
        }
        SettingsMsg::CreatorTapped => {
            state.creator_taps += 1;
            if state.creator_taps >= 3 {
                state.creator_taps = 0;
                state.creator_unlocked = !state.creator_unlocked;
            }
        }
        #[cfg(feature = "self-update")]
        SettingsMsg::AutoCheckUpdatesToggled => state.auto_check_updates = !state.auto_check_updates,
    }
    Task::none()
}

fn toggle_tls(state: &mut AppState, option: TlsOption) {
    let tls = &mut state.tls_options;
    match option {
        TlsOption::AcceptInvalidCerts => tls.accept_invalid_certs = !tls.accept_invalid_certs,
        TlsOption::Http1Only => tls.http1_only = !tls.http1_only,
        TlsOption::ForceTls12 => tls.pin = toggled_pin(tls.pin, TlsPin::Tls12),
        TlsOption::ForceTls13 => tls.pin = toggled_pin(tls.pin, TlsPin::Tls13),
    }
    // The client owns its TLS config and pool, so a change needs a new one.
    state.invalidate_http_client();
}

/// Selecting the active pin clears it; selecting another replaces it.
fn toggled_pin(current: TlsPin, selected: TlsPin) -> TlsPin {
    if current == selected { TlsPin::Any } else { selected }
}

fn edit_proxy(
    state: &mut AppState,
    apply: impl FnOnce(&mut crate::domain::proxy::ProxySettings),
) {
    apply(&mut state.proxy_settings);
    // Clients own the proxy configuration and their connection pools, so an
    // edit needs fresh clients.
    state.invalidate_http_client();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::settings::Page;

    fn app() -> (AppState, crate::test_support::TempDir) {
        let dir = crate::test_support::TempDir::new("settings");
        (crate::app::boot::load(dir.path().to_path_buf()), dir)
    }

    fn send(state: &mut AppState, msg: SettingsMsg) -> Task<Message> {
        crate::app::update::update(state, Message::Settings(msg))
    }

    #[test]
    fn settings_open_on_a_page_and_close() {
        let (mut state, _dir) = app();
        let _ = send(&mut state, SettingsMsg::PageSelected(Page::General));
        assert_eq!(state.settings_page, Some(Page::General));
        assert!(state.any_visible_code_editor_focused(), "app undo stands down for the script editors");
        let _ = send(&mut state, SettingsMsg::PageSelected(Page::Appearance));
        assert!(!state.any_visible_code_editor_focused());
        let _ = send(&mut state, SettingsMsg::Closed);
        assert_eq!(state.settings_page, None);
    }

    #[test]
    fn the_font_preset_switches_the_live_fonts() {
        use crate::ui::theme::{FontPreset, font_preset, mono, ui_font};

        let (mut state, _dir) = app();
        let _ = send(&mut state, SettingsMsg::FontPresetChanged(FontPreset::Bruno));
        assert_eq!(state.font_preset, FontPreset::Bruno);
        assert_eq!(font_preset(), FontPreset::Bruno);
        assert_eq!(ui_font(), FontPreset::Bruno.ui_font());
        assert_eq!(mono(), FontPreset::Bruno.mono_font());

        let _ = send(&mut state, SettingsMsg::FontPresetChanged(FontPreset::Rustman));
        assert_eq!(state.font_preset, FontPreset::Rustman);
        assert_eq!(font_preset(), FontPreset::Rustman);
    }

    #[test]
    fn zoom_choices_are_clamped_like_the_shortcuts() {
        let (mut state, _dir) = app();
        let _ = send(&mut state, SettingsMsg::ZoomSelected(1.25));
        assert!((state.ui_scale - 1.25).abs() < f64::EPSILON);
        let _ = send(&mut state, SettingsMsg::ZoomSelected(9.0));
        assert!((state.ui_scale - MAX_ZOOM).abs() < f64::EPSILON);
    }

    #[test]
    fn the_identity_is_kept_in_settings_and_never_written_to_git_config() {
        let (mut state, _dir) = app();
        assert_eq!(send(&mut state, SettingsMsg::GitNameChanged("Ada".into())).units(), 0);
        assert_eq!(send(&mut state, SettingsMsg::GitEmailChanged("ada@example.invalid".into())).units(), 0);
        assert_eq!((state.git_user_name.as_str(), state.git_user_email.as_str()), ("Ada", "ada@example.invalid"));
    }

    #[test]
    fn the_tls_version_pins_exclude_each_other() {
        let (mut state, _dir) = app();
        let _ = send(&mut state, SettingsMsg::TlsOptionToggled(TlsOption::ForceTls12));
        let _ = send(&mut state, SettingsMsg::TlsOptionToggled(TlsOption::ForceTls13));
        assert_eq!(state.tls_options.pin, TlsPin::Tls13);
    }

    #[test]
    fn proxy_messages_edit_the_global_proxy_and_collections_override_it() {
        use crate::domain::collection::{Collection, CollectionProxy, CollectionSettings, ProxyMode};
        use crate::domain::proxy::{GlobalProxyMode, ProxyEndpoint, ResolvedProxy};

        let (mut state, _dir) = app();
        let _ = send(
            &mut state,
            SettingsMsg::ProxyModeChanged(GlobalProxyMode::Custom),
        );
        let _ = send(&mut state, SettingsMsg::ProxyProtocolChanged("https".into()));
        let _ = send(
            &mut state,
            SettingsMsg::ProxyHostnameChanged("proxy.internal".into()),
        );
        let _ = send(&mut state, SettingsMsg::ProxyPortChanged("8443".into()));
        let _ = send(&mut state, SettingsMsg::ProxyAuthToggled);
        let _ = send(
            &mut state,
            SettingsMsg::ProxyUsernameChanged("ada".into()),
        );
        let _ = send(
            &mut state,
            SettingsMsg::ProxyPasswordChanged("secret".into()),
        );
        let _ = send(
            &mut state,
            SettingsMsg::ProxyBypassChanged("*.internal".into()),
        );
        assert!(state.session_dirty);
        let global = ResolvedProxy::Custom(ProxyEndpoint {
            protocol: "https".into(),
            hostname: "proxy.internal".into(),
            port: "8443".into(),
            username: "ada".into(),
            password: "secret".into(),
            auth_enabled: true,
            bypass_proxy: "*.internal".into(),
        });
        assert_eq!(state.global_proxy(), global);
        assert_eq!(state.proxy_for_collection(None), global);

        let mut collection = Collection::new("Off".into());
        collection.id = "off-collection".into();
        collection.settings = Some(Box::new(CollectionSettings {
            proxy: CollectionProxy {
                mode: ProxyMode::Off,
                ..CollectionProxy::default()
            },
            ..CollectionSettings::default()
        }));
        state.collections.push(collection);
        assert_eq!(state.proxy_for_collection(Some("off-collection")), ResolvedProxy::Off);
        assert_eq!(state.proxy_for_collection(Some("missing")), global);

        let _ = send(&mut state, SettingsMsg::ProxyHostnameChanged(String::new()));
        let error = state
            .http_for_with(&state.global_proxy(), None)
            .unwrap_err();
        assert!(error.contains("proxy hostname is empty"), "{error}");
    }
}
