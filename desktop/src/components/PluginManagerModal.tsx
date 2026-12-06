import React, { useEffect, useMemo, useState } from "react";
import type {
  PluginNodeGroup,
  PluginPatch,
  PluginRecord,
  PluginsOverviewResponse,
} from "@animus/client";
import type { UiPluginDefinition } from "../plugins/types";
import type { AppearanceSettings } from "../theme";
import { CloseIcon } from "./Icons";

type ManagerTab = "global" | "nodes" | "ui";

interface PluginManagerModalProps {
  overview: PluginsOverviewResponse | null;
  loading: boolean;
  error: string | null;
  appearance: AppearanceSettings;
  uiPlugins: UiPluginDefinition[];
  onClose: () => void;
  onRefresh: () => Promise<void>;
  onReload: () => Promise<void>;
  onImportCapabilityPlugin: () => Promise<void>;
  onPatchPlugin: (id: string, patch: PluginPatch) => Promise<void>;
  onDeletePlugin: (id: string) => Promise<void>;
  onChangeAppearance: (next: AppearanceSettings) => void;
  onImportUiPlugin: () => Promise<void>;
  onRemoveUiPlugin: (id: string) => Promise<void>;
}

const KIND_BADGE: Record<string, string> = {
  builtin: "builtin",
  js: "js",
  command: "cmd",
  mcp: "mcp",
};

export const PluginManagerModal: React.FC<PluginManagerModalProps> = ({
  overview,
  loading,
  error,
  appearance,
  uiPlugins,
  onClose,
  onRefresh,
  onReload,
  onImportCapabilityPlugin,
  onPatchPlugin,
  onDeletePlugin,
  onChangeAppearance,
  onImportUiPlugin,
  onRemoveUiPlugin,
}) => {
  const [tab, setTab] = useState<ManagerTab>("global");
  const [nodeSearch, setNodeSearch] = useState("");
  const [selectedDeviceId, setSelectedDeviceId] = useState<string | null>(null);
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);

  const nodes = overview?.nodes ?? [];
  const globalPlugins = overview?.global ?? [];

  useEffect(() => {
    const first = nodes[0];
    if (!selectedDeviceId && first) {
      setSelectedDeviceId(first.device_id);
    }
  }, [nodes, selectedDeviceId]);

  const filteredNodes = useMemo(() => {
    const q = nodeSearch.trim().toLowerCase();
    if (!q) return nodes;
    return nodes.filter(
      (n) =>
        n.device_id.toLowerCase().includes(q) ||
        n.label.toLowerCase().includes(q) ||
        (n.peer_id ?? "").toLowerCase().includes(q),
    );
  }, [nodes, nodeSearch]);

  const activeNode: PluginNodeGroup | null = useMemo(() => {
    return nodes.find((n) => n.device_id === selectedDeviceId) ?? nodes[0] ?? null;
  }, [nodes, selectedDeviceId]);

  async function handleToggle(rec: PluginRecord) {
    setBusyId(rec.id);
    try {
      await onPatchPlugin(rec.id, { enabled: !rec.enabled });
    } finally {
      setBusyId(null);
    }
  }

  async function handleDelete(rec: PluginRecord) {
    setBusyId(rec.id);
    try {
      await onDeletePlugin(rec.id);
    } finally {
      setBusyId(null);
    }
  }

  function renderPluginCard(rec: PluginRecord, allowMutate: boolean) {
    const isExpanded = expandedId === `${tab}:${rec.id}`;
    const isBusy = busyId === rec.id;
    const statusColor =
      rec.status === "loaded"
        ? "bg-emerald-500"
        : rec.status === "disabled"
          ? "bg-zinc-400"
          : "bg-red-500";

    return (
      <div
        key={`${rec.id}:${rec.character_scope ?? "all"}`}
        className="rounded-md border border-[var(--border)] bg-[var(--surface-muted)] overflow-hidden"
      >
        <div className="px-3 py-2.5 flex items-center justify-between gap-2">
          <button
            type="button"
            onClick={() => setExpandedId(isExpanded ? null : `${tab}:${rec.id}`)}
            className="flex-1 min-w-0 text-left cursor-pointer"
          >
            <div className="flex items-center gap-2 flex-wrap">
              <span className={`w-1.5 h-1.5 rounded-full shrink-0 ${statusColor}`} />
              <span className="font-medium text-[var(--fg)] truncate">{rec.name || rec.id}</span>
              <span className="text-[10px] px-1.5 py-0.5 rounded border border-[var(--border)] text-[var(--fg-muted)] font-mono">
                {KIND_BADGE[rec.kind] ?? rec.kind}
              </span>
              <span className="text-[10px] px-1.5 py-0.5 rounded border border-[var(--border)] text-[var(--fg-muted)]">
                {rec.scope === "global" ? "global" : "node"}
              </span>
              {rec.version && (
                <span className="text-[10px] text-[var(--fg-muted)] font-mono">v{rec.version}</span>
              )}
              <span className="text-[10px] text-[var(--fg-muted)]">
                {rec.capabilities.length} fn{rec.capabilities.length === 1 ? "" : "s"}
              </span>
            </div>
            {rec.description && (
              <div className="text-[11px] text-[var(--fg-muted)] mt-0.5 truncate">
                {rec.description}
              </div>
            )}
            {rec.error && (
              <div className="text-[11px] text-red-500 mt-1 break-all">{rec.error}</div>
            )}
          </button>

          {allowMutate && !rec.builtin && (
            <div className="flex items-center gap-1.5 shrink-0">
              <button
                type="button"
                disabled={isBusy}
                onClick={() => handleToggle(rec)}
                className={`px-2 py-1 rounded text-[11px] border cursor-pointer transition-colors ${
                  rec.enabled
                    ? "border-[var(--accent)] text-[var(--accent)]"
                    : "border-[var(--border)] text-[var(--fg-muted)]"
                }`}
              >
                {rec.enabled ? "Enabled" : "Disabled"}
              </button>
              <button
                type="button"
                disabled={isBusy}
                onClick={() => handleDelete(rec)}
                className="px-2 py-1 rounded text-[11px] border border-[var(--border)] text-[var(--fg-muted)] hover:text-red-500 cursor-pointer"
              >
                Remove
              </button>
            </div>
          )}
        </div>

        {isExpanded && (
          <div className="px-3 pb-3 pt-1 border-t border-[var(--border)] space-y-1.5 bg-[var(--surface)]">
            <div className="text-[10px] font-mono text-[var(--fg-muted)]">
              id: {rec.id}
              {rec.character_scope ? ` · character: ${rec.character_scope}` : ""}
            </div>
            {rec.capabilities.length === 0 ? (
              <div className="text-[11px] text-[var(--fg-muted)]">No exported functions.</div>
            ) : (
              <div className="space-y-1">
                {rec.capabilities.map((cap) => (
                  <div
                    key={cap.name}
                    className="p-2 rounded border border-[var(--border)] bg-[var(--surface-muted)]"
                  >
                    <div className="font-mono text-[11px] text-[var(--fg)]">{cap.name}</div>
                    <div className="font-mono text-[10px] text-[var(--fg-muted)] break-all mt-0.5">
                      {cap.signature}
                    </div>
                    {cap.description && (
                      <div className="text-[11px] text-[var(--fg-muted)] mt-0.5">
                        {cap.description}
                      </div>
                    )}
                  </div>
                ))}
              </div>
            )}
          </div>
        )}
      </div>
    );
  }

  return (
    <div className="fixed inset-0 z-50 bg-black/45 flex items-center justify-center p-4">
      <div className="w-full max-w-[780px] max-h-[82vh] rounded-lg border border-[var(--border)] bg-[var(--surface)] overflow-hidden text-xs flex flex-col">
        {/* Header */}
        <div className="h-11 px-4 border-b border-[var(--border)] flex items-center justify-between shrink-0">
          <div className="flex items-center gap-3">
            <span className="font-semibold text-[var(--fg)]">Plugin Manager</span>
            <div className="flex items-center gap-1">
              {(
                [
                  ["global", `Global (${globalPlugins.length})`],
                  ["nodes", `Nodes (${nodes.length})`],
                  ["ui", `UI (${uiPlugins.length})`],
                ] as Array<[ManagerTab, string]>
              ).map(([key, label]) => (
                <button
                  key={key}
                  type="button"
                  onClick={() => setTab(key)}
                  className={`px-2.5 py-1 rounded text-[11px] cursor-pointer transition-colors ${
                    tab === key
                      ? "bg-[var(--accent)] text-white font-medium"
                      : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="w-6 h-6 rounded flex items-center justify-center text-[var(--fg-muted)] hover:text-[var(--fg)] cursor-pointer"
          >
            <CloseIcon />
          </button>
        </div>

        {/* Action bar for capability tabs */}
        {tab !== "ui" && (
          <div className="px-4 py-2 border-b border-[var(--border)] bg-[var(--surface-muted)] flex items-center justify-between gap-2 shrink-0">
            <div className="text-[11px] text-[var(--fg-muted)] truncate">
              {tab === "global"
                ? "Global plugins appear in the O(1) prompt directory across all nodes."
                : "Node-scoped plugins stay out of the prompt prefix and are discovered on demand via plugins.discover."}
            </div>
            <div className="flex items-center gap-1.5 shrink-0">
              <button
                type="button"
                disabled={loading}
                onClick={() => void onImportCapabilityPlugin()}
                className="px-2.5 py-1 rounded border border-[var(--border)] bg-[var(--surface)] text-[var(--fg)] hover:border-[var(--accent)] cursor-pointer"
              >
                Import Folder
              </button>
              <button
                type="button"
                disabled={loading}
                onClick={() => void onReload()}
                className="px-2.5 py-1 rounded border border-[var(--border)] bg-[var(--surface)] text-[var(--fg)] hover:border-[var(--accent)] cursor-pointer"
              >
                Reload
              </button>
              <button
                type="button"
                disabled={loading}
                onClick={() => void onRefresh()}
                className="px-2.5 py-1 rounded border border-[var(--border)] bg-[var(--surface)] text-[var(--fg-muted)] hover:text-[var(--fg)] cursor-pointer"
              >
                {loading ? "Syncing..." : "Refresh"}
              </button>
            </div>
          </div>
        )}

        {error && (
          <div className="px-4 py-2 bg-red-500/10 border-b border-red-500/30 text-red-500 text-[11px] shrink-0">
            {error}
          </div>
        )}

        {/* Body */}
        <div className="flex-1 min-h-0 overflow-hidden flex">
          {tab === "global" && (
            <div className="flex-1 overflow-y-auto p-4 space-y-2">
              {overview?.plugins_dir && (
                <div className="text-[10px] font-mono text-[var(--fg-muted)] mb-2">
                  dir: {overview.plugins_dir}
                </div>
              )}
              {globalPlugins.length === 0 ? (
                <div className="text-center py-8 text-[var(--fg-muted)]">
                  No global plugins registered.
                </div>
              ) : (
                globalPlugins.map((rec) => renderPluginCard(rec, true))
              )}
            </div>
          )}

          {tab === "nodes" && (
            <>
              {/* Left node selector (scales cleanly to many cluster devices) */}
              <div className="w-[210px] border-r border-[var(--border)] flex flex-col shrink-0">
                <div className="p-2 border-b border-[var(--border)]">
                  <input
                    type="text"
                    value={nodeSearch}
                    onChange={(e) => setNodeSearch(e.target.value)}
                    placeholder="Filter nodes..."
                    className="w-full px-2 py-1 rounded border border-[var(--border)] bg-[var(--surface-muted)] text-[var(--fg)] text-[11px] outline-none"
                  />
                </div>
                <div className="flex-1 overflow-y-auto p-2 space-y-1">
                  {filteredNodes.map((n) => {
                    const isActive = activeNode?.device_id === n.device_id;
                    return (
                      <button
                        key={n.device_id}
                        type="button"
                        onClick={() => setSelectedDeviceId(n.device_id)}
                        className={`w-full px-2.5 py-2 rounded text-left cursor-pointer border transition-colors ${
                          isActive
                            ? "border-[var(--accent)] bg-[var(--surface-muted)]"
                            : "border-transparent hover:bg-[var(--surface-muted)]"
                        }`}
                      >
                        <div className="flex items-center justify-between gap-1">
                          <span className="font-medium text-[var(--fg)] truncate">
                            {n.label}
                            {n.is_self ? " (this)" : ""}
                          </span>
                          <span
                            className={`w-1.5 h-1.5 rounded-full shrink-0 ${
                              n.online ? "bg-emerald-500" : "bg-zinc-400"
                            }`}
                          />
                        </div>
                        <div className="text-[10px] text-[var(--fg-muted)] mt-0.5">
                          {n.online ? `${n.plugins.length} plugins` : "offline"}
                        </div>
                      </button>
                    );
                  })}
                </div>
              </div>

              {/* Right plugin list for selected node */}
              <div className="flex-1 overflow-y-auto p-4 space-y-2">
                {!activeNode ? (
                  <div className="text-center py-8 text-[var(--fg-muted)]">No nodes available.</div>
                ) : !activeNode.online ? (
                  <div className="text-center py-8 text-[var(--fg-muted)]">
                    Node `{activeNode.label}` is currently offline.
                  </div>
                ) : activeNode.plugins.length === 0 ? (
                  <div className="text-center py-8 text-[var(--fg-muted)]">
                    No plugins reported on `{activeNode.label}`.
                  </div>
                ) : (
                  <>
                    <div className="text-[11px] text-[var(--fg-muted)] mb-2">
                      Node <span className="font-mono text-[var(--fg)]">{activeNode.label}</span>
                      {!activeNode.is_self && (
                        <span>
                          {" "}
                          · invoke via <span className="font-mono">{`{ device: "${activeNode.label}" }`}</span>
                        </span>
                      )}
                    </div>
                    {activeNode.plugins.map((rec) => renderPluginCard(rec, activeNode.is_self))}
                  </>
                )}
              </div>
            </>
          )}

          {tab === "ui" && (
            <div className="flex-1 overflow-y-auto p-4 space-y-3">
              <div className="flex items-center justify-between">
                <span className="text-[11px] text-[var(--fg-muted)]">
                  Desktop UI Shells & Slot Widgets
                </span>
                <button
                  type="button"
                  onClick={() => void onImportUiPlugin()}
                  className="px-2.5 py-1 rounded border border-[var(--border)] bg-[var(--surface-muted)] text-[var(--fg)] hover:border-[var(--accent)] cursor-pointer"
                >
                  Import UI Plugin
                </button>
              </div>
              <div className="space-y-2">
                <div className="px-3 py-2.5 rounded-md border border-[var(--border)] bg-[var(--surface-muted)] flex items-center justify-between">
                  <div>
                    <div className="font-medium text-[var(--fg)]">Default Minimal Shell</div>
                    <div className="text-[11px] text-[var(--fg-muted)]">
                      Built-in three-pane Animus desktop interface.
                    </div>
                  </div>
                  <button
                    type="button"
                    onClick={() => onChangeAppearance({ ...appearance, activePluginId: null })}
                    className={`px-2.5 py-1 rounded text-[11px] border cursor-pointer ${
                      !appearance.activePluginId
                        ? "border-[var(--accent)] text-[var(--accent)] font-medium"
                        : "border-[var(--border)] text-[var(--fg-muted)]"
                    }`}
                  >
                    {!appearance.activePluginId ? "Active" : "Use"}
                  </button>
                </div>

                {uiPlugins.map((p) => {
                  const isActive = appearance.activePluginId === p.id;
                  return (
                    <div
                      key={p.id}
                      className="px-3 py-2.5 rounded-md border border-[var(--border)] bg-[var(--surface-muted)] flex items-center justify-between gap-2"
                    >
                      <div className="min-w-0">
                        <div className="flex items-center gap-2">
                          <span className="font-medium text-[var(--fg)] truncate">{p.name}</span>
                          {p.builtin && (
                            <span className="text-[10px] px-1.5 py-0.5 rounded border border-[var(--border)] text-[var(--fg-muted)]">
                              builtin
                            </span>
                          )}
                        </div>
                        {p.description && (
                          <div className="text-[11px] text-[var(--fg-muted)] truncate mt-0.5">
                            {p.description}
                          </div>
                        )}
                      </div>
                      <div className="flex items-center gap-1.5 shrink-0">
                        <button
                          type="button"
                          onClick={() =>
                            onChangeAppearance({ ...appearance, activePluginId: p.id })
                          }
                          className={`px-2.5 py-1 rounded text-[11px] border cursor-pointer ${
                            isActive
                              ? "border-[var(--accent)] text-[var(--accent)] font-medium"
                              : "border-[var(--border)] text-[var(--fg-muted)]"
                          }`}
                        >
                          {isActive ? "Active" : "Use"}
                        </button>
                        {!p.builtin && (
                          <button
                            type="button"
                            onClick={() => void onRemoveUiPlugin(p.id)}
                            className="px-2 py-1 rounded text-[11px] border border-[var(--border)] text-[var(--fg-muted)] hover:text-red-500 cursor-pointer"
                          >
                            Remove
                          </button>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  );
};
