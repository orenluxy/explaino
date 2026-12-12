//! Password-field decision table. Fail closed: only a positive "not a password" read clears it.
//!
//! | UIA `IsPassword` | Win32 focused window                       | Verdict      |
//! |------------------|--------------------------------------------|--------------|
//! | true             | any                                        | Password     |
//! | any              | edit control with `ES_PASSWORD` / pw char  | Password     |
//! | false            | anything else                              | NotPassword  |
//! | unreadable       | edit control, positively read: no password | NotPassword (the only pass without UIA) |
//! | unreadable       | not an edit control, or unknown            | Password (we cannot tell what has focus) |
//!
//! A `Password` verdict means: no text, no TextPattern read, no clipboard fallback, no keystroke.

/// What the Win32 side learned about the focused window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EditSignal {
    /// Edit-type class with `ES_PASSWORD` or a password character.
    Password,
    /// Edit-type class, style and password character read: not a password field.
    EditNotPassword,
    /// The focused window is not an edit-type class: Win32 cannot tell.
    NotAnEdit,
    /// No focused window, or the read failed.
    #[default]
    Unknown,
}

/// What the platform could learn about the focused element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PasswordSignals {
    /// UI Automation `IsPassword` of the focused element; `None` = unreadable.
    pub uia_is_password: Option<bool>,
    pub edit: EditSignal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordVerdict {
    Password,
    NotPassword,
}

pub fn password_verdict(s: PasswordSignals) -> PasswordVerdict {
    match (s.uia_is_password, s.edit) {
        (Some(true), _) | (_, EditSignal::Password) => PasswordVerdict::Password,
        (Some(false), _) => PasswordVerdict::NotPassword,
        (None, EditSignal::EditNotPassword) => PasswordVerdict::NotPassword,
        (None, _) => PasswordVerdict::Password,
    }
}

/// `ES_PASSWORD` (0x20) and `EM_GETPASSWORDCHAR` mean "password" only for edit-type classes;
/// on other classes the same bit or message id means something else.
pub fn edit_style_applies(class_name: &str) -> bool {
    let c = class_name.to_ascii_lowercase();
    c == "edit"
        || c.starts_with("windowsforms10.edit")
        || c.starts_with("richedit")
        || c == "tedit"
        || c == "tmaskedit"
}
