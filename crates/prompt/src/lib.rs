//! Prompt builder: level, depth stages, language modes, about-me, untrusted-text delimiting. Owner: T6.
//!
//! Output is provider-neutral: a system string plus a list of turns. Each turn holds text parts
//! and attachment references (an index into `CaptureBundle::attachments`; the bytes travel
//! separately and the provider adapter attaches them). The model gets the image itself (PLAN 20.6).
//!
//! Security (PLAN 5 row 4): the model has no tools and its output is text only. Every captured
//! string (selected text, window title, process name, URL) sits between delimiters that the
//! system prompt declares to be DATA. The delimiter name is lengthened until no captured string
//! contains it, so captured text cannot close the block.
//!
//! All wording lives in `texts.rs`. Its quality is UNMEASURED until the eval bench (T17) exists.

pub mod languages;
pub mod texts;

use contracts::{AttachmentKind, AttachmentOrigin, CaptureBundle, Level, LanguageMode, Role, Stage, Turn};
use serde::{Deserialize, Serialize};

pub use languages::{Dir, Language, Languages};

/// Longest about-me note used, in characters. Longer notes are cut.
pub const ABOUT_ME_MAX_CHARS: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PromptError {
    #[error("language list invalid: {0}")]
    Languages(String),
    #[error("unknown language code: {0}")]
    UnknownLanguage(String),
    #[error("language mode is ask-each-time but no choice was given")]
    LanguageChoiceMissing,
    #[error("nothing to explain: no text, no attachment and no question")]
    NothingToExplain,
}

/// The language decision after the engine's chooser ran. No local language detection exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedLanguage {
    /// Instruct the model to answer in this language code.
    Code(String),
    /// Instruct the model to answer in the language of the captured text.
    SameAsText,
}

/// Turn the settings mode into a resolved language. `chosen` is the popup chooser's answer,
/// only needed for `AskEachTime` (it also serves the one-answer switch: pass it to override).
pub fn resolve_language(mode: &LanguageMode, chosen: Option<&str>) -> Result<ResolvedLanguage, PromptError> {
    if let Some(code) = chosen {
        return Ok(ResolvedLanguage::Code(code.to_string()));
    }
    match mode {
        LanguageMode::Always(code) => Ok(ResolvedLanguage::Code(code.clone())),
        LanguageMode::SameAsText => Ok(ResolvedLanguage::SameAsText),
        LanguageMode::AskEachTime => Err(PromptError::LanguageChoiceMissing),
    }
}

/// What the user asked for with a quick action (mini menu). `Explain` is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickAction {
    #[default]
    Explain,
    Translate,
    Summarize,
    DraftReply,
}

/// Everything the builder needs. Borrowed; the engine owns the data.
#[derive(Debug, Clone)]
pub struct PromptInput<'a> {
    pub capture: &'a CaptureBundle,
    pub level: Level,
    pub language: ResolvedLanguage,
    /// The stage to produce NOW. With no previous turns this is the start stage ("start at 2/3").
    pub stage: Stage,
    /// Completed exchanges so far, NOT including the first context message (the builder rebuilds
    /// that from `capture` every time, so requests are stateless). Expected shape: assistant answers
    /// and the user's follow-up questions, in order.
    pub previous: &'a [Turn],
    pub about_me: &'a str,
    pub action: QuickAction,
    /// A question the user typed. With no previous turns it goes into the first message;
    /// otherwise it is the new turn and keeps the stage rule.
    pub followup: Option<&'a str>,
}

/// One piece of a turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Part {
    Text { text: String },
    /// Index into `CaptureBundle::attachments`.
    Attachment { index: usize },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptTurn {
    pub role: Role,
    pub parts: Vec<Part>,
}

/// Provider-neutral request body: the adapter maps it to its own wire format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptMessages {
    pub system: String,
    pub turns: Vec<PromptTurn>,
}

/// Build with the language list shipped in the binary.
pub fn build(input: &PromptInput) -> Result<PromptMessages, PromptError> {
    build_with(input, &Languages::builtin())
}

/// Build with a given language list (tests and later custom lists).
pub fn build_with(input: &PromptInput, languages: &Languages) -> Result<PromptMessages, PromptError> {
    let cap = input.capture;
    let has_text = cap.text.as_deref().is_some_and(|t| !t.trim().is_empty());
    let followup = input.followup.map(str::trim).filter(|q| !q.is_empty());
    if !has_text && cap.attachments.is_empty() && followup.is_none() && input.previous.is_empty() {
        return Err(PromptError::NothingToExplain);
    }

    let language_rule = match &input.language {
        ResolvedLanguage::SameAsText => texts::language_same_as_text(),
        ResolvedLanguage::Code(code) => {
            let lang = languages.get(code).ok_or_else(|| PromptError::UnknownLanguage(code.clone()))?;
            texts::language_always(lang)
        }
    };

    let about: String = input.about_me.trim().chars().take(ABOUT_ME_MAX_CHARS).collect();
    let tag = pick_tag(&untrusted_strings(cap, &about));

    let about_block = (!about.is_empty())
        .then(|| format!("{}\n{}\n{}", texts::about_begin_marker(&tag), about, texts::about_end_marker(&tag)));
    let system = texts::system(&tag, input.level, &language_rule, about_block.as_deref());

    let mut turns: Vec<PromptTurn> = Vec::new();

    // First message: the captured data, the task, and (for a first request) the stage rule.
    let mut first = vec![Part::Text { text: context_text(cap, &tag, input.action, has_text) }];
    if input.previous.is_empty() {
        let mut tail = String::new();
        if let Some(q) = followup {
            tail.push_str(&texts::user_question(q));
            tail.push('\n');
        }
        tail.push_str(&texts::start_instruction(input.stage));
        first.push(Part::Text { text: tail });
    }
    for index in 0..cap.attachments.len() {
        first.push(Part::Attachment { index });
    }
    turns.push(PromptTurn { role: Role::User, parts: first });

    // Replay previous turns. Providers need strict alternation, so a deepening step the engine did
    // not record as a user turn is restored with the fixed continue instruction for its stage.
    for t in input.previous {
        match t.role {
            Role::Assistant => {
                if turns.last().is_some_and(|l| l.role == Role::Assistant) {
                    push_user_text(&mut turns, texts::continue_instruction(t.stage));
                }
                turns.push(PromptTurn { role: Role::Assistant, parts: vec![Part::Text { text: t.text.clone() }] });
            }
            Role::User => push_user_text(&mut turns, t.text.clone()),
        }
    }

    // The new turn (only when there is history; a first request is already complete above).
    if !input.previous.is_empty() {
        let text = match followup {
            Some(q) => texts::followup_instruction(q, input.stage),
            None => texts::continue_instruction(input.stage),
        };
        push_user_text(&mut turns, text);
    }

    Ok(PromptMessages { system, turns })
}

fn push_user_text(turns: &mut Vec<PromptTurn>, text: String) {
    match turns.last_mut() {
        Some(last) if last.role == Role::User => last.parts.push(Part::Text { text }),
        _ => turns.push(PromptTurn { role: Role::User, parts: vec![Part::Text { text }] }),
    }
}

fn untrusted_strings<'a>(cap: &'a CaptureBundle, about: &'a str) -> Vec<&'a str> {
    let mut v: Vec<&str> = vec![cap.window_title.as_str(), cap.process_name.as_str(), about];
    if let Some(t) = &cap.text {
        v.push(t);
    }
    if let Some(u) = &cap.url {
        v.push(u);
    }
    v
}

/// Choose a delimiter name that no untrusted string contains (case-insensitive), so none of them
/// can contain a marker built from it. Deterministic: stem, then stem_2, stem_3, ...
fn pick_tag(strings: &[&str]) -> String {
    let lowered: Vec<String> = strings.iter().map(|s| s.to_ascii_lowercase()).collect();
    let mut tag = texts::DELIMITER_STEM.to_string();
    let mut n = 1u32;
    while lowered.iter().any(|s| s.contains(&tag.to_ascii_lowercase())) {
        n += 1;
        tag = format!("{}_{n}", texts::DELIMITER_STEM);
    }
    tag
}

fn context_text(cap: &CaptureBundle, tag: &str, action: QuickAction, has_text: bool) -> String {
    let mut s = String::new();
    s.push_str(texts::data_block_intro());
    s.push('\n');
    s.push_str(&texts::begin_marker(tag));
    s.push('\n');
    s.push_str(&format!("{} {}\n", texts::label_window_title(), one_line(&cap.window_title)));
    s.push_str(&format!("{} {}\n", texts::label_process_name(), one_line(&cap.process_name)));
    if let Some(u) = &cap.url {
        s.push_str(&format!("{} {}\n", texts::label_url(), one_line(u)));
    }
    match (&cap.text, has_text) {
        (Some(t), true) => {
            s.push_str(texts::label_selected_text());
            s.push('\n');
            s.push_str(t);
            s.push('\n');
        }
        _ => {
            s.push_str(texts::no_text_selected());
            s.push('\n');
        }
    }
    if !cap.attachments.is_empty() {
        s.push_str(texts::attachments_intro());
        s.push('\n');
        for (i, a) in cap.attachments.iter().enumerate() {
            s.push_str(&texts::attachment_line(i + 1, kind_name(a.kind), origin_name(a.origin)));
            s.push('\n');
        }
    }
    s.push_str(&texts::end_marker(tag));
    s.push('\n');
    if !has_text && !cap.attachments.is_empty() {
        s.push_str(texts::attachment_only_note());
        s.push('\n');
    }
    s.push_str(texts::action_instruction(&action));
    s
}

/// Titles and URLs are one line by nature; a newline inside one must not fake a new data line.
fn one_line(s: &str) -> String {
    s.replace(['\r', '\n', '\u{0085}', '\u{2028}', '\u{2029}', '\u{000B}', '\u{000C}'], " ")
}

fn kind_name(k: AttachmentKind) -> &'static str {
    match k {
        AttachmentKind::Image => "image",
        AttachmentKind::Pdf => "PDF",
    }
}

fn origin_name(o: AttachmentOrigin) -> &'static str {
    match o {
        AttachmentOrigin::Screenshot => "screenshot",
        AttachmentOrigin::Region => "marked region",
        AttachmentOrigin::File => "file",
        AttachmentOrigin::Clipboard => "clipboard",
    }
}

/// Plain-text rendering of a request, used by the golden tests and handy in logs-free debugging.
pub fn render_plain(m: &PromptMessages) -> String {
    let mut out = String::new();
    out.push_str("=== SYSTEM ===\n");
    out.push_str(&m.system);
    if !m.system.ends_with('\n') {
        out.push('\n');
    }
    for t in &m.turns {
        out.push_str(match t.role {
            Role::User => "=== USER ===\n",
            Role::Assistant => "=== ASSISTANT ===\n",
        });
        for p in &t.parts {
            match p {
                Part::Text { text } => {
                    out.push_str(text);
                    if !text.ends_with('\n') {
                        out.push('\n');
                    }
                }
                Part::Attachment { index } => out.push_str(&format!("[attachment #{index}]\n")),
            }
        }
    }
    out
}
