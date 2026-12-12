// Test fixture: a contracts file that gained a provider the declaration does not cover.
pub enum ProviderId {
    #[serde(rename = "anthropic")]
    Anthropic,
    #[serde(rename = "mistral")]
    Mistral,
}
