//! Typed, user-facing errors. A provider error body never reaches the user (PLAN: V1b note).

use contracts::{ProviderError, UiLanguage};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserError {
    NoProvider,
    NoKey,
    LanguageChoiceNeeded,
    NothingToExplain,
    /// The blocklist (default plus user rules) could not be built. Nothing is sent.
    BlocklistInvalid,
    CaptureFailed,
    SettingsUnreadable,
    Offline,
    Auth,
    RateLimited { retry_after_secs: Option<u64> },
    /// HTTP 400 about the page count of a PDF.
    PdfTooManyPages,
    Unsupported,
    /// The provider refused the request (HTTP 400, other reasons).
    ProviderRejected,
    ProviderDown { status: u16 },
    ProviderOther,
    Internal,
}

impl UserError {
    /// Stable id for the UI strings files.
    pub fn code(&self) -> &'static str {
        match self {
            UserError::NoProvider => "no_provider",
            UserError::NoKey => "no_key",
            UserError::LanguageChoiceNeeded => "language_choice_needed",
            UserError::NothingToExplain => "nothing_to_explain",
            UserError::BlocklistInvalid => "blocklist_invalid",
            UserError::CaptureFailed => "capture_failed",
            UserError::SettingsUnreadable => "settings_unreadable",
            UserError::Offline => "offline",
            UserError::Auth => "auth",
            UserError::RateLimited { .. } => "rate_limited",
            UserError::PdfTooManyPages => "pdf_too_many_pages",
            UserError::Unsupported => "unsupported",
            UserError::ProviderRejected => "provider_rejected",
            UserError::ProviderDown { .. } => "provider_down",
            UserError::ProviderOther => "provider_other",
            UserError::Internal => "internal",
        }
    }

    /// Short fixed text in the UI language. Carries no provider body and no captured content.
    pub fn message(&self, lang: UiLanguage) -> String {
        let he = lang == UiLanguage::He;
        let pick = |he_text: &str, en_text: &str| if he { he_text.to_string() } else { en_text.to_string() };
        match self {
            UserError::NoProvider => pick("לא נבחר ספק. פתחו את ההגדרות ובחרו ספק.", "No provider is chosen. Open settings and pick one."),
            UserError::NoKey => pick("חסר מפתח API לספק הנבחר. הוסיפו אותו בהגדרות.", "The chosen provider has no API key. Add one in settings."),
            UserError::LanguageChoiceNeeded => pick("בחרו שפה להסבר.", "Choose a language for the explanation."),
            UserError::NothingToExplain => pick("לא נמצא מה להסביר. סמנו טקסט או אזור במסך.", "Nothing to explain. Select some text or an area of the screen."),
            UserError::BlocklistInvalid => pick("רשימת החסימה לא תקינה, לכן לא נשלח דבר. תקנו אותה בהגדרות.", "The block list is invalid, so nothing was sent. Fix it in settings."),
            UserError::CaptureFailed => pick("לא הצלחנו לקרוא את החלון. נסו שוב.", "Could not read the window. Try again."),
            UserError::SettingsUnreadable => pick("לא הצלחנו לקרוא את ההגדרות.", "Could not read the settings."),
            UserError::Offline => pick("אין חיבור לאינטרנט. בדקו את החיבור ונסו שוב.", "You are offline. Check your connection and try again."),
            UserError::Auth => pick("הספק דחה את המפתח. בדקו אותו בהגדרות.", "The provider rejected the key. Check it in settings."),
            UserError::RateLimited { .. } => pick("הספק מגביל כרגע את הבקשות. נסו שוב בעוד רגע.", "The provider is limiting requests right now. Try again in a moment."),
            UserError::PdfTooManyPages => pick("קובץ ה-PDF ארוך מדי לספק הזה. נסו קובץ קצר יותר.", "This PDF has too many pages for this provider. Try a shorter file."),
            UserError::Unsupported => pick("הספק הזה לא תומך בסוג הקובץ. בחרו ספק אחר.", "This provider does not support this kind of file. Choose another provider."),
            UserError::ProviderRejected => pick("הספק לא קיבל את הבקשה.", "The provider did not accept the request."),
            UserError::ProviderDown { .. } => pick("הספק לא זמין כרגע. נסו שוב מאוחר יותר.", "The provider is not available right now. Try again later."),
            UserError::ProviderOther => pick("משהו השתבש מול הספק.", "Something went wrong with the provider."),
            UserError::Internal => pick("שגיאה פנימית.", "Internal error."),
        }
    }

    /// Map a provider failure. `had_pdf` says the request carried a PDF.
    pub fn from_provider(e: &ProviderError, had_pdf: bool) -> UserError {
        match e {
            ProviderError::Auth => UserError::Auth,
            ProviderError::RateLimited { retry_after_secs } => UserError::RateLimited { retry_after_secs: *retry_after_secs },
            ProviderError::Network(_) => UserError::Offline,
            ProviderError::BadRequest(body) => {
                if had_pdf && body.to_ascii_lowercase().contains("page") {
                    UserError::PdfTooManyPages
                } else {
                    UserError::ProviderRejected
                }
            }
            ProviderError::Unsupported(_) => UserError::Unsupported,
            ProviderError::Server { status } => UserError::ProviderDown { status: *status },
            ProviderError::Cancelled => UserError::ProviderOther,
            ProviderError::Other(_) => UserError::ProviderOther,
        }
    }
}
