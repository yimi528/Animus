import inkscreenBoldUrl from "../../assets/fonts/inkscreen.b.ttf?url";
import inkscreenRegularUrl from "../../assets/fonts/inkscreen.r.ttf?url";
import type { UiPluginDefinition } from "../types";
import { CaffeineRoomShell } from "./CaffeineRoomShell";

const CAFFEINE_FONTS_CSS = `
@font-face {
  font-family: "inkscreen";
  font-weight: 400;
  font-style: normal;
  src: url("${inkscreenRegularUrl}") format("truetype");
}
@font-face {
  font-family: "inkscreen";
  font-weight: 700;
  font-style: normal;
  src: url("${inkscreenBoldUrl}") format("truetype");
}

html, body, #root, button, input, textarea, select, .font-mono, svg text {
  font-family: "inkscreen", "Inksans CJK SC W4", "Inksans CJK JP W4", "PingFang SC", "Hiragino Sans", sans-serif !important;
  -webkit-font-smoothing: none;
}

::selection {
  background-color: var(--fg);
  color: var(--bg);
}
`;

export const CAFFEINE_INKSCREEN_PLUGIN: UiPluginDefinition = {
  id: "caffeine-inkscreen",
  name: "Caffeine Ink (coffeeroom)",
  description: "Animus 3-pane layout with Caffeine Ink components and bundled Inkscreen 14 font",
  author: "Animus Built-in",
  version: "0.4.0",
  builtin: true,
  ownsPalette: true,
  styleCss: CAFFEINE_FONTS_CSS,
  ShellComponent: CaffeineRoomShell,
};
