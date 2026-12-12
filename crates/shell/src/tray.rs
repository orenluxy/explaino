// Owner: T9
//! Tray menu as pure data. The tray icon itself is built by the app crate (Tauri's tray API, in `src-tauri`);
//! this module fixes the items, their ids and their texts, and maps a clicked id back to a [`TrayAction`].
//! Reporting goes through `ShellEvents::on_event(ShellEvent::TrayAction(..))`.

use contracts::UiLanguage;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrayAction {
    /// Open the mini menu now, same as the main hotkey (useful when the hotkey is not set or conflicts).
    OpenMenu,
    /// Start region marking, same as the region hotkey.
    MarkRegion,
    OpenSettings,
    /// Switch the global hotkeys off or on without quitting.
    TogglePause,
    Quit,
}

impl TrayAction {
    pub const ALL: [TrayAction; 5] = [
        TrayAction::OpenMenu,
        TrayAction::MarkRegion,
        TrayAction::OpenSettings,
        TrayAction::TogglePause,
        TrayAction::Quit,
    ];

    /// The id string given to the native tray item.
    pub fn id(self) -> &'static str {
        match self {
            TrayAction::OpenMenu => "tray_open_menu",
            TrayAction::MarkRegion => "tray_mark_region",
            TrayAction::OpenSettings => "tray_open_settings",
            TrayAction::TogglePause => "tray_toggle_pause",
            TrayAction::Quit => "tray_quit",
        }
    }

    pub fn from_id(id: &str) -> Option<TrayAction> {
        TrayAction::ALL.into_iter().find(|a| a.id() == id)
    }

    pub fn label(self, lang: UiLanguage) -> &'static str {
        match (self, lang) {
            (TrayAction::OpenMenu, UiLanguage::He) => "פתח תפריט",
            (TrayAction::OpenMenu, _) => "Open menu",
            (TrayAction::MarkRegion, UiLanguage::He) => "סמן אזור",
            (TrayAction::MarkRegion, _) => "Mark a region",
            (TrayAction::OpenSettings, UiLanguage::He) => "הגדרות",
            (TrayAction::OpenSettings, _) => "Settings",
            (TrayAction::TogglePause, UiLanguage::He) => "השהה קיצורי מקלדת",
            (TrayAction::TogglePause, _) => "Pause hotkeys",
            (TrayAction::Quit, UiLanguage::He) => "יציאה",
            (TrayAction::Quit, _) => "Quit",
        }
    }
}

/// One row of the tray menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayEntry {
    Item { action: TrayAction, label: &'static str, enabled: bool },
    Separator,
}

/// What the tray menu shows. Every item stays enabled: the tray is a second way in that needs no hotkey.
pub fn tray_menu(lang: UiLanguage) -> Vec<TrayEntry> {
    let item = |a: TrayAction| TrayEntry::Item { action: a, label: a.label(lang), enabled: true };
    vec![
        item(TrayAction::OpenMenu),
        item(TrayAction::MarkRegion),
        TrayEntry::Separator,
        item(TrayAction::OpenSettings),
        item(TrayAction::TogglePause),
        TrayEntry::Separator,
        item(TrayAction::Quit),
    ]
}

/// Tooltip of the tray icon (no product name here: the app crate adds it from the brand file).
pub const TOOLTIP_KEY: &str = "tray.tooltip";

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn ids_are_unique_and_round_trip() {
        let ids: HashSet<_> = TrayAction::ALL.iter().map(|a| a.id()).collect();
        assert_eq!(ids.len(), TrayAction::ALL.len());
        for a in TrayAction::ALL {
            assert_eq!(TrayAction::from_id(a.id()), Some(a));
        }
        assert_eq!(TrayAction::from_id("nope"), None);
    }

    #[test]
    fn menu_has_every_action_once_and_quit_last() {
        for lang in [UiLanguage::He, UiLanguage::En] {
            let m = tray_menu(lang);
            let actions: Vec<_> = m
                .iter()
                .filter_map(|e| if let TrayEntry::Item { action, .. } = e { Some(*action) } else { None })
                .collect();
            assert_eq!(actions.len(), TrayAction::ALL.len());
            assert_eq!(actions.iter().collect::<HashSet<_>>().len(), actions.len());
            assert_eq!(actions.last(), Some(&TrayAction::Quit));
            assert!(!matches!(m.first(), Some(TrayEntry::Separator)));
            assert!(!matches!(m.last(), Some(TrayEntry::Separator)));
        }
    }

    #[test]
    fn labels_follow_language_and_are_not_empty() {
        for a in TrayAction::ALL {
            assert!(!a.label(UiLanguage::He).is_empty());
            assert!(!a.label(UiLanguage::En).is_empty());
            assert_ne!(a.label(UiLanguage::He), a.label(UiLanguage::En));
        }
    }
}
