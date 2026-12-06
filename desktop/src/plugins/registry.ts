import type { DiskUiPluginPack } from "../env";
import { CAFFEINE_INKSCREEN_PLUGIN } from "./builtins/caffeineInkscreen";
import { CLOUDRA_ACID_PLUGIN } from "./builtins/cloudraAcid";
import type { UiPluginDefinition } from "./types";

const STYLE_TAG_ID = "animus-ui-plugin-style";

export const BUILTIN_UI_PLUGINS: UiPluginDefinition[] = [
  CLOUDRA_ACID_PLUGIN,
  CAFFEINE_INKSCREEN_PLUGIN,
];

export function mergeUiPlugins(diskPacks: DiskUiPluginPack[]): UiPluginDefinition[] {
  const userPlugins: UiPluginDefinition[] = diskPacks.map((p) => ({
    id: p.id,
    name: p.name,
    description: p.description,
    author: p.author,
    version: p.version,
    builtin: false,
    styleCss: p.styleCss,
    widgetCode: p.widgetCode,
  }));
  return [...BUILTIN_UI_PLUGINS, ...userPlugins];
}

export function applyActivePluginStyle(plugin: UiPluginDefinition | null): void {
  const existing = document.getElementById(STYLE_TAG_ID);
  if (!plugin?.styleCss) {
    existing?.remove();
    return;
  }
  let tag = existing as HTMLStyleElement | null;
  if (!tag) {
    tag = document.createElement("style");
    tag.id = STYLE_TAG_ID;
    document.head.appendChild(tag);
  }
  tag.textContent = plugin.styleCss;
}
