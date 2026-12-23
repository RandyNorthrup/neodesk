// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native localized UI string bundles (`en`, `es`, `fr`, `de`, `ja`, `ko`, `pt-BR`, `zh-CN`) with
//! automatic POSIX / BCP-47 locale resolution and graceful English fallback.

/// Supported desktop UI locales.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Locale {
    /// English (default fallback).
    #[default]
    En,
    /// Spanish (`Español`).
    Es,
    /// French (`Français`).
    Fr,
    /// German (`Deutsch`).
    De,
    /// Japanese (`日本語`).
    Ja,
    /// Korean (`한국어`).
    Ko,
    /// Brazilian Portuguese (`Português (Brasil)`).
    PtBr,
    /// Simplified Chinese (`简体中文`).
    ZhCn,
}

impl Locale {
    /// All supported locales in presentation order.
    pub const ALL: [Self; 8] = [Self::En, Self::Es, Self::Fr, Self::De, Self::Ja, Self::Ko, Self::PtBr, Self::ZhCn];

    /// Canonical BCP-47 language tag.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Es => "es",
            Self::Fr => "fr",
            Self::De => "de",
            Self::Ja => "ja",
            Self::Ko => "ko",
            Self::PtBr => "pt-BR",
            Self::ZhCn => "zh-CN",
        }
    }

    /// Native autonym for language pickers.
    #[must_use]
    pub const fn native_name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::Es => "Español",
            Self::Fr => "Français",
            Self::De => "Deutsch",
            Self::Ja => "日本語",
            Self::Ko => "한국어",
            Self::PtBr => "Português (Brasil)",
            Self::ZhCn => "简体中文",
        }
    }

    /// Parse a POSIX (`es_MX.UTF-8`, `pt_BR.UTF-8`, `zh_CN.UTF-8`, `de_DE.UTF-8@euro`) or BCP-47
    /// (`ja-JP`, `pt-BR`, `zh-Hans`, `ko`) language tag.
    #[must_use]
    pub fn from_tag(tag: &str) -> Option<Self> {
        let trimmed = tag.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("c") || trimmed.eq_ignore_ascii_case("posix") {
            return None;
        }
        let primary = trimmed.split(['_', '-', '.', '@']).next().unwrap_or_default().to_ascii_lowercase();
        match primary.as_str() {
            "en" => Some(Self::En),
            "es" => Some(Self::Es),
            "fr" => Some(Self::Fr),
            "de" => Some(Self::De),
            "ja" => Some(Self::Ja),
            "ko" => Some(Self::Ko),
            "pt" => Some(Self::PtBr),
            "zh" => Some(Self::ZhCn),
            _ => None,
        }
    }

    /// Resolve a locale from an explicit preference (`"auto"` or tag) and standard POSIX environment variables
    /// (`NEODESK_LANG`, `LC_ALL`, `LC_MESSAGES`, `LANG`), falling back cleanly to [`Locale::En`].
    #[must_use]
    pub fn resolve_with_env(
        preference: Option<&str>,
        neodesk_lang: Option<&str>,
        lc_all: Option<&str>,
        lc_messages: Option<&str>,
        lang: Option<&str>,
    ) -> Self {
        for candidate in [preference, neodesk_lang, lc_all, lc_messages, lang].into_iter().flatten() {
            let trimmed = candidate.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
                continue;
            }
            if let Some(locale) = Self::from_tag(trimmed) {
                return locale;
            }
        }
        Self::En
    }

    /// Detect the active locale from process environment variables (`NEODESK_LANG`, `LC_ALL`, `LC_MESSAGES`, `LANG`).
    #[must_use]
    pub fn detect_system() -> Self {
        Self::resolve_with_env(
            None,
            std::env::var("NEODESK_LANG").ok().as_deref(),
            std::env::var("LC_ALL").ok().as_deref(),
            std::env::var("LC_MESSAGES").ok().as_deref(),
            std::env::var("LANG").ok().as_deref(),
        )
    }
}

/// Core desktop shell localized UI string table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiStrings {
    /// Active locale represented by this bundle.
    pub locale: Locale,
    // Launcher
    /// Launcher search entry placeholder.
    pub launcher_placeholder: &'static str,
    /// Launcher empty-query / no-match hint.
    pub launcher_no_results: &'static str,
    // Power Menu
    /// Lock screen power action.
    pub power_lock: &'static str,
    /// Sleep / suspend power action.
    pub power_sleep: &'static str,
    /// Restart power action.
    pub power_restart: &'static str,
    /// Shut down power action.
    pub power_shutdown: &'static str,
    /// Log out power action.
    pub power_logout: &'static str,
    // Top bar & Quick Settings
    /// Wi-Fi & Network tooltip.
    pub bar_network: &'static str,
    /// Bluetooth tooltip.
    pub bar_bluetooth: &'static str,
    /// Volume / Sound tooltip.
    pub bar_sound: &'static str,
    /// Battery / Power tooltip.
    pub bar_battery: &'static str,
    /// Notifications tooltip.
    pub bar_notifications: &'static str,
    /// Settings button label.
    pub settings: &'static str,
    // On-Screen Keyboard
    /// On-Screen Keyboard window title.
    pub osk_title: &'static str,
    /// Compact OSK header title.
    pub osk_title_compact: &'static str,
    /// Emoji face title.
    pub osk_emoji_title: &'static str,
    /// Flip to Emoji button label.
    pub osk_emoji_btn: &'static str,
    /// Flip back to Keyboard button label.
    pub osk_keys_btn: &'static str,
    /// Floating mode toggle label.
    pub osk_float_btn: &'static str,
    /// Dock back to edge button label.
    pub osk_dock_btn: &'static str,
    /// Hide keyboard tooltip.
    pub osk_hide_tooltip: &'static str,
    /// Keyboard layout picker tooltip.
    pub osk_layout_tooltip: &'static str,
    // Screenshot Annotate & Crop
    /// Screenshot annotate/crop action label.
    pub screenshot_annotate: &'static str,
    /// Crop tool label.
    pub tool_crop: &'static str,
    /// Pen tool label.
    pub tool_pen: &'static str,
    /// Arrow tool label.
    pub tool_arrow: &'static str,
    /// Highlight rectangle tool label.
    pub tool_rect: &'static str,
    /// Blur / redact tool label.
    pub tool_redact: &'static str,
    /// Undo button label.
    pub action_undo: &'static str,
    /// Copy button label.
    pub action_copy: &'static str,
    /// Save button label.
    pub action_save: &'static str,
    /// Cancel / Close button label.
    pub action_cancel: &'static str,
}

const EN: UiStrings = UiStrings {
    locale: Locale::En,
    launcher_placeholder: "Search apps, files, web, or calculate…",
    launcher_no_results: "No matching results",
    power_lock: "Lock",
    power_sleep: "Sleep",
    power_restart: "Restart",
    power_shutdown: "Shut down",
    power_logout: "Log out",
    bar_network: "Network",
    bar_bluetooth: "Bluetooth",
    bar_sound: "Sound",
    bar_battery: "Battery",
    bar_notifications: "Notifications",
    settings: "Settings",
    osk_title: "On-Screen Keyboard",
    osk_title_compact: "Keyboard",
    osk_emoji_title: "Emoji & Symbols",
    osk_emoji_btn: "Emoji",
    osk_keys_btn: "Keys",
    osk_float_btn: "Float",
    osk_dock_btn: "Dock",
    osk_hide_tooltip: "Hide Keyboard (Super+Ctrl+K)",
    osk_layout_tooltip: "Keyboard Layout",
    screenshot_annotate: "Annotate & Crop",
    tool_crop: "Crop",
    tool_pen: "Pen",
    tool_arrow: "Arrow",
    tool_rect: "Box",
    tool_redact: "Redact",
    action_undo: "Undo",
    action_copy: "Copy",
    action_save: "Save",
    action_cancel: "Cancel",
};

const ES: UiStrings = UiStrings {
    locale: Locale::Es,
    launcher_placeholder: "Buscar aplicaciones, archivos, web o calcular…",
    launcher_no_results: "Sin resultados",
    power_lock: "Bloquear",
    power_sleep: "Suspender",
    power_restart: "Reiniciar",
    power_shutdown: "Apagar",
    power_logout: "Cerrar sesión",
    bar_network: "Red",
    bar_bluetooth: "Bluetooth",
    bar_sound: "Sonido",
    bar_battery: "Batería",
    bar_notifications: "Notificaciones",
    settings: "Configuración",
    osk_title: "Teclado en pantalla",
    osk_title_compact: "Teclado",
    osk_emoji_title: "Emojis y símbolos",
    osk_emoji_btn: "Emoji",
    osk_keys_btn: "Teclas",
    osk_float_btn: "Flotar",
    osk_dock_btn: "Anclar",
    osk_hide_tooltip: "Ocultar teclado (Super+Ctrl+K)",
    osk_layout_tooltip: "Distribución de teclado",
    screenshot_annotate: "Anotar y recortar",
    tool_crop: "Recortar",
    tool_pen: "Lápiz",
    tool_arrow: "Flecha",
    tool_rect: "Marco",
    tool_redact: "Censurar",
    action_undo: "Deshacer",
    action_copy: "Copiar",
    action_save: "Guardar",
    action_cancel: "Cancelar",
};

const FR: UiStrings = UiStrings {
    locale: Locale::Fr,
    launcher_placeholder: "Rechercher apps, fichiers, web ou calculer…",
    launcher_no_results: "Aucun résultat",
    power_lock: "Verrouiller",
    power_sleep: "Veille",
    power_restart: "Redémarrer",
    power_shutdown: "Éteindre",
    power_logout: "Déconnexion",
    bar_network: "Réseau",
    bar_bluetooth: "Bluetooth",
    bar_sound: "Son",
    bar_battery: "Batterie",
    bar_notifications: "Notifications",
    settings: "Paramètres",
    osk_title: "Clavier visuel",
    osk_title_compact: "Clavier",
    osk_emoji_title: "Émojis et symboles",
    osk_emoji_btn: "Émoji",
    osk_keys_btn: "Touches",
    osk_float_btn: "Flottant",
    osk_dock_btn: "Ancrer",
    osk_hide_tooltip: "Masquer le clavier (Super+Ctrl+K)",
    osk_layout_tooltip: "Disposition du clavier",
    screenshot_annotate: "Annoter et rogner",
    tool_crop: "Rogner",
    tool_pen: "Stylo",
    tool_arrow: "Flèche",
    tool_rect: "Cadre",
    tool_redact: "Masquer",
    action_undo: "Annuler",
    action_copy: "Copier",
    action_save: "Enregistrer",
    action_cancel: "Fermer",
};

const DE: UiStrings = UiStrings {
    locale: Locale::De,
    launcher_placeholder: "Apps, Dateien, Web suchen oder rechnen…",
    launcher_no_results: "Keine Treffer",
    power_lock: "Sperren",
    power_sleep: "Ruhezustand",
    power_restart: "Neu starten",
    power_shutdown: "Herunterfahren",
    power_logout: "Abmelden",
    bar_network: "Netzwerk",
    bar_bluetooth: "Bluetooth",
    bar_sound: "Ton",
    bar_battery: "Akku",
    bar_notifications: "Benachrichtigungen",
    settings: "Einstellungen",
    osk_title: "Bildschirmtastatur",
    osk_title_compact: "Tastatur",
    osk_emoji_title: "Emojis & Symbole",
    osk_emoji_btn: "Emoji",
    osk_keys_btn: "Tasten",
    osk_float_btn: "Schweben",
    osk_dock_btn: "Andocken",
    osk_hide_tooltip: "Tastatur ausblenden (Super+Ctrl+K)",
    osk_layout_tooltip: "Tastaturlayout",
    screenshot_annotate: "Markieren & Zuschneiden",
    tool_crop: "Zuschneiden",
    tool_pen: "Stift",
    tool_arrow: "Pfeil",
    tool_rect: "Rahmen",
    tool_redact: "Schwärzen",
    action_undo: "Rückgängig",
    action_copy: "Kopieren",
    action_save: "Speichern",
    action_cancel: "Abbrechen",
};

const JA: UiStrings = UiStrings {
    locale: Locale::Ja,
    launcher_placeholder: "アプリ、ファイル、Web検索、計算…",
    launcher_no_results: "一致する結果がありません",
    power_lock: "ロック",
    power_sleep: "スリープ",
    power_restart: "再起動",
    power_shutdown: "シャットダウン",
    power_logout: "ログアウト",
    bar_network: "ネットワーク",
    bar_bluetooth: "Bluetooth",
    bar_sound: "サウンド",
    bar_battery: "バッテリー",
    bar_notifications: "通知",
    settings: "設定",
    osk_title: "オンスクリーンキーボード",
    osk_title_compact: "キーボード",
    osk_emoji_title: "絵文字と記号",
    osk_emoji_btn: "絵文字",
    osk_keys_btn: "キー",
    osk_float_btn: "フローティング",
    osk_dock_btn: "固定",
    osk_hide_tooltip: "キーボードを隠す (Super+Ctrl+K)",
    osk_layout_tooltip: "キーボード配列",
    screenshot_annotate: "注釈と切り抜き",
    tool_crop: "切り抜き",
    tool_pen: "ペン",
    tool_arrow: "矢印",
    tool_rect: "枠",
    tool_redact: "モザイク",
    action_undo: "元に戻す",
    action_copy: "コピー",
    action_save: "保存",
    action_cancel: "キャンセル",
};

const KO: UiStrings = UiStrings {
    locale: Locale::Ko,
    launcher_placeholder: "앱, 파일, 웹 검색 또는 계산…",
    launcher_no_results: "일치하는 결과 없음",
    power_lock: "잠금",
    power_sleep: "절전",
    power_restart: "다시 시작",
    power_shutdown: "시스템 종료",
    power_logout: "로그아웃",
    bar_network: "네트워크",
    bar_bluetooth: "블루투스",
    bar_sound: "소리",
    bar_battery: "배터리",
    bar_notifications: "알림",
    settings: "설정",
    osk_title: "화상 키보드",
    osk_title_compact: "키보드",
    osk_emoji_title: "이모지 및 기호",
    osk_emoji_btn: "이모지",
    osk_keys_btn: "키",
    osk_float_btn: "플로팅",
    osk_dock_btn: "고정",
    osk_hide_tooltip: "키보드 숨기기 (Super+Ctrl+K)",
    osk_layout_tooltip: "키보드 배열",
    screenshot_annotate: "주석 및 자르기",
    tool_crop: "자르기",
    tool_pen: "펜",
    tool_arrow: "화살표",
    tool_rect: "사각형",
    tool_redact: "가리기",
    action_undo: "실행 취소",
    action_copy: "복사",
    action_save: "저장",
    action_cancel: "취소",
};

const PT_BR: UiStrings = UiStrings {
    locale: Locale::PtBr,
    launcher_placeholder: "Pesquisar apps, arquivos, web ou calcular…",
    launcher_no_results: "Nenhum resultado encontrado",
    power_lock: "Bloquear",
    power_sleep: "Suspender",
    power_restart: "Reiniciar",
    power_shutdown: "Desligar",
    power_logout: "Sair",
    bar_network: "Rede",
    bar_bluetooth: "Bluetooth",
    bar_sound: "Som",
    bar_battery: "Bateria",
    bar_notifications: "Notificações",
    settings: "Configurações",
    osk_title: "Teclado na tela",
    osk_title_compact: "Teclado",
    osk_emoji_title: "Emojis e símbolos",
    osk_emoji_btn: "Emoji",
    osk_keys_btn: "Teclas",
    osk_float_btn: "Flutuar",
    osk_dock_btn: "Fixar",
    osk_hide_tooltip: "Ocultar teclado (Super+Ctrl+K)",
    osk_layout_tooltip: "Layout do teclado",
    screenshot_annotate: "Anotar e recortar",
    tool_crop: "Recortar",
    tool_pen: "Caneta",
    tool_arrow: "Seta",
    tool_rect: "Caixa",
    tool_redact: "Ocultar",
    action_undo: "Desfazer",
    action_copy: "Copiar",
    action_save: "Salvar",
    action_cancel: "Cancelar",
};

const ZH_CN: UiStrings = UiStrings {
    locale: Locale::ZhCn,
    launcher_placeholder: "搜索应用、文件、网页或计算…",
    launcher_no_results: "无匹配结果",
    power_lock: "锁定",
    power_sleep: "睡眠",
    power_restart: "重新启动",
    power_shutdown: "关机",
    power_logout: "注销",
    bar_network: "网络",
    bar_bluetooth: "蓝牙",
    bar_sound: "声音",
    bar_battery: "电池",
    bar_notifications: "通知",
    settings: "设置",
    osk_title: "屏幕键盘",
    osk_title_compact: "键盘",
    osk_emoji_title: "表情与符号",
    osk_emoji_btn: "表情",
    osk_keys_btn: "按键",
    osk_float_btn: "悬浮",
    osk_dock_btn: "停靠",
    osk_hide_tooltip: "隐藏键盘 (Super+Ctrl+K)",
    osk_layout_tooltip: "键盘布局",
    screenshot_annotate: "标注与裁剪",
    tool_crop: "裁剪",
    tool_pen: "画笔",
    tool_arrow: "箭头",
    tool_rect: "方框",
    tool_redact: "遮挡",
    action_undo: "撤销",
    action_copy: "复制",
    action_save: "保存",
    action_cancel: "取消",
};

/// Fetch the static localized [`UiStrings`] bundle for `locale`.
#[must_use]
pub const fn strings_for(locale: Locale) -> &'static UiStrings {
    match locale {
        Locale::En => &EN,
        Locale::Es => &ES,
        Locale::Fr => &FR,
        Locale::De => &DE,
        Locale::Ja => &JA,
        Locale::Ko => &KO,
        Locale::PtBr => &PT_BR,
        Locale::ZhCn => &ZH_CN,
    }
}

/// Fetch the [`UiStrings`] bundle for the current system environment.
#[must_use]
pub fn current_strings() -> &'static UiStrings {
    strings_for(Locale::detect_system())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_posix_and_bcp47_tags_and_falls_back_to_english() {
        assert_eq!(Locale::from_tag("en_US.UTF-8"), Some(Locale::En));
        assert_eq!(Locale::from_tag("es_MX.UTF-8"), Some(Locale::Es));
        assert_eq!(Locale::from_tag("fr-CA"), Some(Locale::Fr));
        assert_eq!(Locale::from_tag("de_DE.UTF-8@euro"), Some(Locale::De));
        assert_eq!(Locale::from_tag("ja_JP.UTF-8"), Some(Locale::Ja));
        assert_eq!(Locale::from_tag("ko-KR"), Some(Locale::Ko));
        assert_eq!(Locale::from_tag("pt_BR.UTF-8"), Some(Locale::PtBr));
        assert_eq!(Locale::from_tag("pt-PT"), Some(Locale::PtBr));
        assert_eq!(Locale::from_tag("zh_CN.UTF-8"), Some(Locale::ZhCn));
        assert_eq!(Locale::from_tag("zh-Hans"), Some(Locale::ZhCn));
        assert_eq!(Locale::from_tag("C.UTF-8"), None);
        assert_eq!(Locale::from_tag("POSIX"), None);
        assert_eq!(Locale::from_tag("zz_ZZ"), None);

        assert_eq!(Locale::resolve_with_env(Some("auto"), None, None, None, Some("fr_FR.UTF-8")), Locale::Fr);
        assert_eq!(Locale::resolve_with_env(Some("auto"), None, None, None, Some("pt_BR.UTF-8")), Locale::PtBr);
        assert_eq!(Locale::resolve_with_env(Some("auto"), None, Some("zh_CN.UTF-8"), None, Some("en")), Locale::ZhCn);
        assert_eq!(Locale::resolve_with_env(Some("ja"), Some("es"), Some("de"), None, Some("en")), Locale::Ja);
        assert_eq!(Locale::resolve_with_env(None, None, None, None, Some("C")), Locale::En);
    }

    #[test]
    fn every_locale_bundle_has_complete_non_empty_translations() {
        for locale in Locale::ALL {
            let s = strings_for(locale);
            assert_eq!(s.locale, locale);
            assert_ne!(locale.code(), "");
            assert_ne!(locale.native_name(), "");
            for field in [
                s.launcher_placeholder,
                s.launcher_no_results,
                s.power_lock,
                s.power_sleep,
                s.power_restart,
                s.power_shutdown,
                s.power_logout,
                s.bar_network,
                s.bar_bluetooth,
                s.bar_sound,
                s.bar_battery,
                s.bar_notifications,
                s.settings,
                s.osk_title,
                s.osk_title_compact,
                s.osk_emoji_title,
                s.osk_emoji_btn,
                s.osk_keys_btn,
                s.osk_float_btn,
                s.osk_dock_btn,
                s.osk_hide_tooltip,
                s.osk_layout_tooltip,
                s.screenshot_annotate,
                s.tool_crop,
                s.tool_pen,
                s.tool_arrow,
                s.tool_rect,
                s.tool_redact,
                s.action_undo,
                s.action_copy,
                s.action_save,
                s.action_cancel,
            ] {
                assert_ne!(field.trim(), "", "empty translation in {locale:?}");
            }
        }
    }
}
