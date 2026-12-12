// Privacy rating per provider card. Source of truth: PLAN section 6 and crates/providers/data/privacy.json (S3):
// anthropic High/no, openai High/no, gemini_paid MediumHigh/no, gemini_free Low/yes (warn + confirm),
// deepseek Low/unknown (warn + confirm), openrouter MediumHigh/varies. Keys match S3's i18n keys
// `privacy.rating.<x>` and `privacy.trains.<x>`.
import type { ProviderId } from "./types";

export type Rating = "high" | "medium_high" | "low";
export type Trains = "yes" | "no" | "unknown" | "varies";
export interface PrivacyView {
  rating: Rating;
  trains: Trains;
  /** Low-rated: show the warning strip, and D14 asks once per session when the setting is on. */
  warn: boolean;
}

/** `tier` matters for Google only. Anything but a known paid key is treated like a free key. */
export function privacyFor(provider: ProviderId, tier: "paid" | "free" | "unknown" | undefined): PrivacyView {
  switch (provider) {
    case "anthropic":
    case "openai":
      return { rating: "high", trains: "no", warn: false };
    case "google":
      return tier === "paid"
        ? { rating: "medium_high", trains: "no", warn: false }
        : { rating: "low", trains: tier === "free" ? "yes" : "unknown", warn: true };
    case "deepseek":
      return { rating: "low", trains: "unknown", warn: true };
    case "openrouter":
      return { rating: "medium_high", trains: "varies", warn: false };
    default:
      return { rating: "low", trains: "unknown", warn: true };
  }
}

/** The warning says "asks once each start" only while that setting is on. */
export function warnKey(confirmOn: boolean): "pv.warn.low.on" | "pv.warn.low.off" {
  return confirmOn ? "pv.warn.low.on" : "pv.warn.low.off";
}
