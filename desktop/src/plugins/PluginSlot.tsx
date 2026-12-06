import React, { useEffect, useRef, useState } from "react";
import type { UiPluginContext, UiPluginDefinition, UiPluginSlotName } from "./types";

interface PluginSlotProps {
  plugin: UiPluginDefinition | null;
  slot: UiPluginSlotName;
  ctx: UiPluginContext;
  className?: string;
}

/**
 * Isolated slot host for both built-in Easter-egg components and user-imported
 * UI plugin widgets. Any runtime error inside a widget is caught and contained
 * within this slot without crashing the main desktop UI.
 */
export const PluginSlot: React.FC<PluginSlotProps> = ({ plugin, slot, ctx, className }) => {
  const hostRef = useRef<HTMLDivElement>(null);
  const [slotError, setSlotError] = useState<string | null>(null);

  useEffect(() => {
    const el = hostRef.current;
    if (!el) return;
    el.innerHTML = "";
    setSlotError(null);

    if (!plugin) return;

    let cleanup: void | (() => void);
    try {
      if (plugin.mountSlot) {
        cleanup = plugin.mountSlot(el, slot, ctx);
      } else if (plugin.widgetCode) {
        const fn = new Function("container", "slot", "ctx", plugin.widgetCode) as (
          container: HTMLElement,
          slot: UiPluginSlotName,
          ctx: UiPluginContext,
        ) => void | (() => void);
        cleanup = fn(el, slot, ctx);
      }
    } catch (err) {
      setSlotError(err instanceof Error ? err.message : String(err));
    }

    return () => {
      try {
        if (typeof cleanup === "function") cleanup();
      } catch {
        // ignore cleanup errors
      }
      el.innerHTML = "";
    };
  }, [plugin, slot, ctx]);

  if (!plugin) return null;

  return (
    <div className={className}>
      <div ref={hostRef} />
      {slotError && (
        <div className="mt-1 px-2 py-1 text-[10px] font-mono border border-[var(--danger)] text-[var(--danger)]">
          [UI Plugin Error: {plugin.id}] {slotError}
        </div>
      )}
    </div>
  );
};
