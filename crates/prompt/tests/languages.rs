use prompt::{resolve_language, Dir, Languages, PromptError, ResolvedLanguage};
use contracts::LanguageMode;

#[test]
fn builtin_list_order_and_dirs() {
    let l = Languages::builtin();
    let codes: Vec<&str> = l.all().iter().map(|x| x.code.as_str()).collect();
    assert_eq!(codes, ["he", "en", "ar", "ru", "fr", "es", "de"], "Hebrew and English first");
    assert_eq!(l.get("he").unwrap().dir, Dir::Rtl);
    assert_eq!(l.get("ar").unwrap().dir, Dir::Rtl);
    assert_eq!(l.get("en").unwrap().dir, Dir::Ltr);
    assert_eq!(l.get("FR").unwrap().code, "fr", "lookup ignores case");
}

#[test]
fn loader_rejects_bad_files() {
    let bad = |json: &str| matches!(Languages::from_json(json), Err(PromptError::Languages(_)));
    assert!(bad("[]"), "empty list");
    assert!(bad("not json"));
    assert!(bad(r#"[{"code":"he","english_name":"Hebrew","native_name":"עברית","dir":"rtl"},{"code":"HE","english_name":"H","native_name":"H","dir":"ltr"}]"#), "duplicate code");
    assert!(bad(r#"[{"code":"he","english_name":"Hebrew","native_name":"עברית","dir":"sideways"}]"#), "bad dir");
    assert!(bad(r#"[{"code":"","english_name":"Hebrew","native_name":"עברית","dir":"rtl"}]"#), "empty code");
    assert!(bad(r#"[{"code":"h e","english_name":"Hebrew","native_name":"עברית","dir":"rtl"}]"#), "bad code shape");
    assert!(bad(r#"[{"code":"he","english_name":" ","native_name":"עברית","dir":"rtl"}]"#), "blank name");
    assert!(bad(r#"[{"code":"he","english_name":"Hebrew","native_name":"עברית","dir":"rtl","typo_field":1}]"#), "unknown field");
}

#[test]
fn language_modes() {
    assert_eq!(resolve_language(&LanguageMode::Always("he".into()), None).unwrap(), ResolvedLanguage::Code("he".into()));
    assert_eq!(resolve_language(&LanguageMode::SameAsText, None).unwrap(), ResolvedLanguage::SameAsText);
    assert_eq!(resolve_language(&LanguageMode::AskEachTime, None), Err(PromptError::LanguageChoiceMissing));
    assert_eq!(resolve_language(&LanguageMode::AskEachTime, Some("fr")).unwrap(), ResolvedLanguage::Code("fr".into()));
    // One-answer switch: a chosen code wins over the mode.
    assert_eq!(resolve_language(&LanguageMode::SameAsText, Some("de")).unwrap(), ResolvedLanguage::Code("de".into()));
}
