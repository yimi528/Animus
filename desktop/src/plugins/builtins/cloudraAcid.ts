import type { UiPluginDefinition } from "../types";
import { CloudraAcidShell } from "./CloudraAcidShell";

export const CLOUDRA_ACID_PLUGIN: UiPluginDefinition = {
  id: "builtin-cloudra-acid",
  name: "Cloudra",
  description:
    "Paper-white & botanical olive Acid aesthetic inspired by Cloudra, with lime actions and borderless notebook prose.",
  author: "Cloudra",
  version: "1.0.0",
  builtin: true,
  ownsPalette: true,
  ShellComponent: CloudraAcidShell,
};
