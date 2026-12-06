import { detectDefaultLocale, type Locale } from "./i18n";

export type ThemeMode = "light" | "dark" | "system";

export interface AppearanceSettings {
  theme: ThemeMode;
  accent: string;
  locale: Locale;
  activePluginId: string | null;
}

export const ACCENT_PRESETS: Array<{ name: string; hex: string }> = [
  { name: "Emerald", hex: "#10b981" },
  { name: "Cobalt", hex: "#3b82f6" },
  { name: "Amber", hex: "#f59e0b" },
  { name: "Rose", hex: "#f43f5e" },
  { name: "Violet", hex: "#8b5cf6" },
  { name: "Monochrome", hex: "#71717a" },
];

const STORAGE_KEY = "animus.desktop.appearance.v1";

export function loadAppearance(): AppearanceSettings {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as Partial<AppearanceSettings>;
      const theme: ThemeMode =
        parsed.theme === "light" || parsed.theme === "dark" || parsed.theme === "system"
          ? parsed.theme
          : "system";
      const accent =
        typeof parsed.accent === "string" && /^#[0-9a-fA-F]{6}$/.test(parsed.accent)
          ? parsed.accent
          : "#10b981";
      const locale: Locale =
        parsed.locale === "zh" || parsed.locale === "ja" || parsed.locale === "en"
          ? parsed.locale
          : detectDefaultLocale();
      const activePluginId =
        typeof parsed.activePluginId === "string" && parsed.activePluginId.trim()
          ? parsed.activePluginId
          : null;
      return { theme, accent, locale, activePluginId };
    }
  } catch {
    // fallback to default
  }
  return { theme: "system", accent: "#10b981", locale: detectDefaultLocale(), activePluginId: null };
}

export function saveAndApplyAppearance(settings: AppearanceSettings): void {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(settings));
  } catch {
    // ignore storage errors
  }
  const prefersDark =
    typeof window !== "undefined" &&
    window.matchMedia &&
    window.matchMedia("(prefers-color-scheme: dark)").matches;
  const resolved =
    settings.theme === "system" ? (prefersDark ? "dark" : "light") : settings.theme;
  document.documentElement.setAttribute("data-theme", resolved);
  document.documentElement.style.setProperty("--accent", settings.accent);
}
