import type {
  ActiveStreamResponse,
  BackupSyncStatus,
  CharacterConfig,
  CharacterMemorySnapshot,
  CharacterPatch,
  CompactOutcome,
  CompactReference,
  ExperienceSummary,
  FullBackupOutcome,
  MemoryLayerName,
  MeteredDecision,
  NetworkIdentity,
  NodeConfigPatch,
  PeerRecord,
  PeerScope,
  PluginMutationResponse,
  PluginPatch,
  PluginReloadResponse,
  PluginsOverviewResponse,
  PrioritySyncResponse,
  PublicNodeConfig,
  RevokeEventsResponse,
  RuntimeStreamEvent,
  ServerPushEvent,
  StreamUploadOutcome,
  ToolSpec,
  TurnOutcome,
} from "./types.js";

export type ProjectItem =
  | { kind: "experience"; id: string }
  | { kind: "job"; id: string }
  | { kind: "file"; relative: string }
  | { kind: "todo"; text: string };

export interface AnimusClientOptions {
  baseUrl?: string;
  apiToken?: string;
  fetchImpl?: typeof fetch;
}

/**
 * Zero-dependency HTTP/SSE client for `animus-node`.
 * Works directly in Electron renderer/main, browsers, and Node 20+.
 */
export class AnimusClient {
  private readonly baseUrl: string;
  private readonly apiToken?: string;
  private readonly fetchImpl: typeof fetch;

  constructor(options: AnimusClientOptions = {}) {
    this.baseUrl = (options.baseUrl ?? "http://127.0.0.1:8787").replace(/\/+$/, "");
    this.apiToken = options.apiToken;
    this.fetchImpl = options.fetchImpl ?? globalThis.fetch.bind(globalThis);
  }

  private buildHeaders(extra?: Record<string, string>): Record<string, string> | undefined {
    if (!this.apiToken && !extra) return undefined;
    return {
      ...(extra ?? {}),
      ...(this.apiToken ? { Authorization: `Bearer ${this.apiToken}` } : {}),
    };
  }

  async diagnostics() {
    return this.jsonRequest<{
      alerts: string[];
      active: number;
      longest: number;
      calls: number;
      errors: number;
      per_minute: number;
      tasks: [string, number, number][];
      history: Array<{ kind: string; time: number }>;
      storage: {
        pending: number;
        usage: null | { calls: number; tokens: number; cost_nanos: number; unknown: number };
      };
    }>("GET", "/api/v1/diagnostics");
  }

  async health(): Promise<{ status: string; service: string }> {
    return this.jsonRequest("GET", "/health");
  }

  // --- Node Configuration ---

  async modelUsage() {
    return this.jsonRequest<Array<{
      model: string; calls: number; redirected: number; input: number; cached: number;
      output: number; cost_nanos: number; unreported: number; unpriced: number;
    }>>("GET", "/api/v1/usage");
  }

  async getConfig(): Promise<PublicNodeConfig> {
    return this.jsonRequest("GET", "/api/v1/config");
  }

  async approvals() {
    return this.jsonRequest<{
      review_all: boolean;
      temporary: number;
      requests: Array<{
        id: string;
        tool: string;
        character: string | null;
        requester: string | null;
        arguments: unknown;
        device: string;
        high_risk: boolean;
        expires_at: number;
      }>;
      history: Array<{
        id: string;
        action: string;
        time: number;
        actor: string | null;
        device: string;
        requester: string | null;
        tool: string;
        character: string | null;
      }>;
    }>("GET", "/api/v1/approvals");
  }

  async decideApproval(id: string, choice: "once" | "deny" | "five_minutes") {
    return this.jsonRequest<boolean>("POST", "/api/v1/approvals", { id, choice });
  }

  async clearApprovals() {
    return this.jsonRequest<boolean>("DELETE", "/api/v1/approvals");
  }

  async patchConfig(patch: NodeConfigPatch): Promise<PublicNodeConfig> {
    return this.jsonRequest("PATCH", "/api/v1/config", patch);
  }

  async listJobs(character: string) {
    return this.jsonRequest<{
      device: string;
      jobs: Array<{
        revision: string; synced: boolean; local_grant: boolean;
        job: {
          id: string; title: string; steps: string[]; results: string[];
          depends_on: string | null; target: string | null; owner: string;
          global: boolean; allow_tools: boolean; attempts: number; error: string | null;
          phase: "ready" | "running" | "pausing" | "paused" | "review" | "failed" | "done" | "cancelled";
        };
      }>;
    }>("GET", `/api/v1/jobs/${encodeURIComponent(character)}`);
  }

  async createJob(character: string, data: {
    title: string; steps: string[]; allow_tools: boolean; depends_on?: string;
  }) {
    return this.jsonRequest<{ id: string }>("POST", `/api/v1/jobs/${encodeURIComponent(character)}`, data);
  }

  async controlJob(character: string, id: string, revision: string,
    action: "cancel" | "pause" | "resume" | "retry" | "handoff", destination?: string,
  ) {
    return this.jsonRequest<boolean>("POST",
      `/api/v1/jobs/${encodeURIComponent(character)}/${encodeURIComponent(id)}`,
      { revision, action, destination });
  }

  async listTasks() {
    return this.jsonRequest<Array<{
      id: string;
      character: string | null;
      command: string;
      started: number;
      finished: number | null;
      status: "running" | "paused" | "completed" | "failed" | "killed" | "unknown";
      code: number | null;
    }>>("GET", "/api/v1/tasks");
  }

  async pauseTask(id: string, pause: boolean) {
    return this.jsonRequest<boolean>("POST", `/api/v1/tasks/${encodeURIComponent(id)}/pause`, pause);
  }

  async cancelTask(id: string) {
    return this.jsonRequest<{ killing: boolean }>("POST", `/api/v1/tasks/${encodeURIComponent(id)}/cancel`);
  }

  // --- Tools & Plugins ---

  async listTools(): Promise<ToolSpec[]> {
    const res = await this.jsonRequest<{ tools: ToolSpec[] }>("GET", "/api/v1/tools");
    return res.tools;
  }

  async channel<T>(action: "profiles" | "read" | "send" | "draft", args: Record<string, unknown> = {}, confirmed = false) {
    return this.jsonRequest<T>("POST", "/api/v1/channels",
      action === "draft" ? { ...args, action } : { action, args, confirmed });
  }

  async unregisterPlugin(pluginId: string): Promise<{ plugin_id: string; removed_tools: string[] }> {
    return this.jsonRequest("DELETE", `/api/v1/plugins/${encodeURIComponent(pluginId)}`);
  }

  // --- P2P Network & Peer Pairing ---

  async sendFile(peer_id: string, name: string, data: string): Promise<boolean> {
    return this.jsonRequest("POST", "/api/v1/files/send", { peer_id, name, data });
  }

  async sendFileChunk(peer_id: string, offer: boolean, part: {
    name: string; offset: number; size: number; digest: string; data: string;
  }) {
    return this.jsonRequest<{ next: number }>("POST", "/api/v1/files/chunk", {peer_id, offer, part});
  }

  async receivedFiles() {
    return this.jsonRequest<Array<{
      id: number;
      name: string;
      sender: string;
      digest: string;
      size: number;
    }>>("GET", "/api/v1/files");
  }

  async downloadFile(id: number, offset = 0): Promise<string> {
    return this.jsonRequest("GET", `/api/v1/files/${id}?offset=${offset}`);
  }

  async deleteFile(id: number): Promise<boolean> {
    return this.jsonRequest("DELETE", `/api/v1/files/${id}`);
  }

  async getNetworkIdentity(): Promise<NetworkIdentity> {
    return this.jsonRequest("GET", "/api/v1/network/identity");
  }

  async presence(action: "active" | "away" | "check") {
    return this.jsonRequest<{ here: string; active: {device: string; expires_at: number} | null }>(
      "POST", "/api/v1/network/presence", { action },
    );
  }

  async listPeers(): Promise<PeerRecord[]> {
    const res = await this.jsonRequest<{ peers: PeerRecord[] }>("GET", "/api/v1/network/peers");
    return res.peers;
  }

  /** Pass the remote node's getNetworkIdentity().endpoint_addr when available. */
  async pairPeer(
    peerId: string,
    label: string,
    scopes: PeerScope[],
    endpointAddr?: NetworkIdentity["endpoint_addr"],
  ): Promise<PeerRecord> {
    return this.jsonRequest("POST", "/api/v1/network/peers", {
      peer_id: peerId,
      label,
      scopes,
      endpoint_addr: endpointAddr,
    });
  }

  async createInvitation() {
    return this.jsonRequest<{
      animus: number; token: string; endpoint_id: string; endpoint_addr: unknown;
    }>("POST", "/api/v1/network/invite");
  }

  async invitationStatus(token: string) {
    return this.jsonRequest<{ candidate: string | null }>("POST", "/api/v1/network/candidate", { token });
  }

  async finishInvitation(token: string, accept?: string) {
    return this.jsonRequest<boolean>("POST", "/api/v1/network/confirm", { token, accept });
  }

  async probePeer(id: string) {
    return this.jsonRequest<{
      status: "online" | "restricted" | "unreachable" | "timeout";
      latency_ms?: number; device?: string; tools?: string[]; reason?: string;
    }>("POST", `/api/v1/network/peers/${encodeURIComponent(id)}/probe`);
  }

  async unpairPeer(peerId: string): Promise<{ peer_id: string; removed: boolean }> {
    return this.jsonRequest("DELETE", `/api/v1/network/peers/${encodeURIComponent(peerId)}`);
  }

  // --- Characters ---

  async listInbox() {
    return this.jsonRequest<Array<{
      id: string;
      character: string;
      time: number;
      read: boolean;
      text: string;
    }>>("GET", "/api/v1/inbox");
  }

  async markInboxRead(id: string): Promise<boolean> {
    return this.jsonRequest("PUT", `/api/v1/inbox/${encodeURIComponent(id)}/read`);
  }

  async listCharacters(): Promise<CharacterConfig[]> {
    const res = await this.jsonRequest<{ characters: CharacterConfig[] }>(
      "GET",
      "/api/v1/characters",
    );
    return res.characters;
  }

  async upsertCharacter(config: CharacterConfig): Promise<CharacterConfig> {
    return this.jsonRequest("POST", "/api/v1/characters", config);
  }

  async listBoards() {
    return this.jsonRequest<Array<{ id: string; name: string; members: string[]; count: number }>>(
      "GET", "/api/v1/boards",
    );
  }

  async createBoard(name: string, members: string[]) {
    return this.jsonRequest<{ id: string }>("POST", "/api/v1/boards", { name, members });
  }

  async readBoard(id: string) {
    return this.jsonRequest<{ id: string; name: string; members: string[]; turns: Array<{
      id: string; time: number; text: string; targets: string[];
      replies: Record<string, { status: "posted" | "passed" | "failed"; text?: string }>;
    }> }>("GET", `/api/v1/boards/${encodeURIComponent(id)}`);
  }

  async postBoard(board: string, message: { id: string; text: string; all: boolean; muted: string[] }) {
    return this.jsonRequest<{ id: string; accepted: boolean }>(
      "POST", `/api/v1/boards/${encodeURIComponent(board)}`, message,
    );
  }

  async getCharacter(characterId: string): Promise<CharacterConfig> {
    return this.jsonRequest("GET", `/api/v1/characters/${encodeURIComponent(characterId)}`);
  }

  async patchCharacter(characterId: string, patch: CharacterPatch): Promise<CharacterConfig> {
    return this.jsonRequest(
      "PATCH",
      `/api/v1/characters/${encodeURIComponent(characterId)}`,
      patch,
    );
  }

  async listProjects(character: string) {
    return this.jsonRequest<{
      projects: Array<{ id: string; name: string; brief: string; items: Record<string, ProjectItem>; finished: string[] }>;
      roots: Record<string, string>;
      jobs: Array<{ id: string; title: string; phase: string }>;
    }>("GET", `/api/v1/characters/${encodeURIComponent(character)}/projects`);
  }

  async updateProject(character: string, change:
    | { action: "create"; name: string; brief: string }
    | { action: "link"; project: string; item: ProjectItem }
    | { action: "unlink" | "finish"; project: string; link: string }
    | { action: "archive"; project: string }
  ) {
    return this.jsonRequest<{ id: string }>("POST", `/api/v1/characters/${encodeURIComponent(character)}/projects`, change);
  }

  async bindProject(character: string, project: string, path: string | null) {
    return this.jsonRequest<boolean>("PUT",
      `/api/v1/characters/${encodeURIComponent(character)}/projects/${encodeURIComponent(project)}/root`, { path });
  }

  async deleteCharacter(characterId: string): Promise<{ character_id: string; deleted: boolean }> {
    return this.jsonRequest("DELETE", `/api/v1/characters/${encodeURIComponent(characterId)}`);
  }

  // --- Memory, Experiences & Dreaming ---

  async getMemory(characterId: string): Promise<CharacterMemorySnapshot> {
    return this.jsonRequest(
      "GET",
      `/api/v1/characters/${encodeURIComponent(characterId)}/memory`,
    );
  }

  async memoryHistory(characterId: string) {
    return this.jsonRequest<Array<{
      id: string;
      layer: MemoryLayerName;
      revision: number;
      time: number;
      device: string;
      content: string;
      locked: boolean;
      source: "manual" | "agent_tool" | "dreaming" | "conflict_fix";
      evidence: Array<{
        event_id: string; experience_id: string; title: string | null; time: number; text: string;
      }>;
    }>>("GET", `/api/v1/characters/${encodeURIComponent(characterId)}/memory/history`);
  }

  async updateMemoryLayer(
    characterId: string,
    layer: MemoryLayerName,
    content: string,
    options?: { locked: boolean; expected_revision: number },
  ): Promise<{ character_id: string; layer: MemoryLayerName; revision: number }> {
    return this.jsonRequest(
      "PUT",
      `/api/v1/characters/${encodeURIComponent(characterId)}/memory/${encodeURIComponent(layer)}`,
      { content, ...options },
    );
  }

  async listSkills(character: string) {
    return this.jsonRequest<Array<{ id: string; source: string; title: string; guide: string; created: number }>>(
      "GET", `/api/v1/characters/${encodeURIComponent(character)}/skills`,
    );
  }

  async learnSkill(character: string, source: string) {
    return this.jsonRequest<{ title: string; guide: string }>(
      "POST", `/api/v1/characters/${encodeURIComponent(character)}/skills/learn`, { source },
    );
  }

  async saveSkill(character: string, source: string, title: string, guide: string) {
    return this.jsonRequest<{ id: string }>(
      "POST", `/api/v1/characters/${encodeURIComponent(character)}/skills`, { source, title, guide },
    );
  }

  async retireSkill(character: string, id: string) {
    return this.jsonRequest<{ id: string }>("DELETE",
      `/api/v1/characters/${encodeURIComponent(character)}/skills/${encodeURIComponent(id)}`);
  }

  async listExperiences(characterId: string): Promise<ExperienceSummary[]> {
    const res = await this.jsonRequest<{ experiences: ExperienceSummary[] }>(
      "GET",
      `/api/v1/characters/${encodeURIComponent(characterId)}/experiences`,
    );
    return res.experiences;
  }

  async searchExperiences(characterId: string, query: {
    query: string;
    source_device_id?: string;
    experience_id?: string;
    since?: number;
    until?: number;
    before?: [number, number];
    limit?: number;
  }) {
    return this.jsonRequest<Array<{
      event_id: string;
      experience_id: string;
      source_device_id: string;
      kind: string;
      text: string;
      cursor: [number, number];
    }>>("POST", `/api/v1/characters/${encodeURIComponent(characterId)}/experiences/search`, query);
  }

  async getExperienceStream(
    characterId: string,
    experienceId: string,
  ): Promise<{ character_id: string; experience_id: string; events: unknown[] }> {
    return this.jsonRequest(
      "GET",
      `/api/v1/characters/${encodeURIComponent(characterId)}/experiences/${encodeURIComponent(experienceId)}/stream`,
    );
  }

  async getActiveStream(characterId: string): Promise<ActiveStreamResponse> {
    return this.jsonRequest(
      "GET",
      `/api/v1/characters/${encodeURIComponent(characterId)}/active-stream`,
    );
  }

  async revokeEvents(
    characterId: string,
    experienceId: string,
    targetEventIds: string[],
    reason?: string,
  ): Promise<RevokeEventsResponse> {
    return this.jsonRequest(
      "POST",
      `/api/v1/characters/${encodeURIComponent(characterId)}/revoke`,
      {
        experience_id: experienceId,
        target_event_ids: targetEventIds,
        reason,
      },
    );
  }

  async triggerDream(characterId: string): Promise<{ outcome: string }> {
    return this.jsonRequest(
      "POST",
      `/api/v1/characters/${encodeURIComponent(characterId)}/dream`,
    );
  }

  async triggerCompact(
    characterId: string,
    extraReferences: CompactReference[] = [],
  ): Promise<CompactOutcome> {
    return this.jsonRequest(
      "POST",
      `/api/v1/characters/${encodeURIComponent(characterId)}/compact`,
      { extra_references: extraReferences },
    );
  }

  // --- Cloud Sync, Per-Experience Stream Upload & 24h Backup ---

  async getSyncStatus(): Promise<BackupSyncStatus> {
    return this.jsonRequest("GET", "/api/v1/sync/status");
  }

  async triggerPrioritySync(): Promise<PrioritySyncResponse> {
    return this.jsonRequest("POST", "/api/v1/sync/priority");
  }

  async uploadExperiences(
    experienceIds: string[],
    forceOnMetered = false,
  ): Promise<StreamUploadOutcome> {
    return this.jsonRequest("POST", "/api/v1/sync/experiences", {
      experience_ids: experienceIds,
      force_on_metered: forceOnMetered,
    });
  }

  async listArchives() {
    return this.jsonRequest<{ directory: string; names: string[] }>("GET", "/api/v1/backup/archives");
  }

  async createPortableArchive(password: string) {
    return this.jsonRequest<{ name: string }>("POST", "/api/v1/backup/archives", { password });
  }

  async recoverArchive(name: string, password: string | undefined, verifyOnly: boolean) {
    return this.jsonRequest<{ files: number; bytes: number; directory: string | null }>(
      "POST", "/api/v1/backup/restore", { name, password, verify_only: verifyOnly },
    );
  }

  async triggerFullBackup(options?: {
    localOnly?: boolean;
    forceOnMetered?: boolean;
  }): Promise<FullBackupOutcome> {
    return this.jsonRequest("POST", "/api/v1/backup/full", {
      local_only: options?.localOnly ?? false,
      force_on_metered: options?.forceOnMetered ?? false,
    });
  }

  async listVault(page: number) {
    return this.jsonRequest<Array<{
      id: string; kind: "file" | "backup"; name: string; digest: string;
      size: number; received: number; created: number;
    }>>("GET", `/api/v1/vault?page=${page}`);
  }

  async localVaultBackups() {
    return this.jsonRequest<string[]>("GET", "/api/v1/vault/local");
  }

  async uploadVault(path: string) {
    return this.jsonRequest<{ name: string }>("POST", "/api/v1/vault", { path });
  }

  async downloadVault(id: string) {
    return this.jsonRequest<{ path: string }>("POST", "/api/v1/vault/download", { id });
  }

  async respondMeteredDecision(
    decision: MeteredDecision,
    remember = false,
  ): Promise<StreamUploadOutcome> {
    return this.jsonRequest("POST", "/api/v1/backup/metered-decision", {
      decision,
      remember,
    });
  }

  // --- Messaging (Non-streaming & Field-tagged SSE Streaming) ---

  async sendMessage(characterId: string, text: string): Promise<TurnOutcome> {
    return this.jsonRequest(
      "POST",
      `/api/v1/characters/${encodeURIComponent(characterId)}/messages`,
      { text },
    );
  }

  /**
   * Streams typed `RuntimeStreamEvent` frames over SSE.
   * Each `delta` frame explicitly tags `field`: `"reasoning_summary" | "message" | "tool_arguments"`.
   */
  async *streamMessage(
    characterId: string,
    text: string,
    signal?: AbortSignal,
  ): AsyncGenerator<RuntimeStreamEvent, void, void> {
    const resp = await this.fetchImpl(
      `${this.baseUrl}/api/v1/characters/${encodeURIComponent(characterId)}/messages/stream`,
      {
        method: "POST",
        headers: this.buildHeaders({
          "Content-Type": "application/json",
          Accept: "text/event-stream",
        }),
        body: JSON.stringify({ text }),
        signal,
      },
    );

    if (!resp.ok) {
      const errText = await resp.text().catch(() => "");
      throw new Error(`Animus stream failed (${resp.status}): ${errText}`);
    }
    if (!resp.body) {
      throw new Error("Animus stream response has no body");
    }

    const reader = resp.body.getReader();
    const decoder = new TextDecoder();
    let buffer = "";

    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        buffer += decoder.decode(value, { stream: true });

        let extracted = extractSseFrame(buffer);
        while (extracted) {
          buffer = extracted.rest;
          const parsed = parseSseFrame(extracted.frame);
          if (parsed) {
            yield parsed;
          }
          extracted = extractSseFrame(buffer);
        }
      }

      buffer += decoder.decode();
      if (buffer.trim().length > 0) {
        const parsed = parseSseFrame(buffer);
        if (parsed) {
          yield parsed;
        }
      }
    } finally {
      reader.releaseLock();
    }
  }

  /**
   * Subscribes to proactive server-pushed events (background task wakeups,
   * character proactive replies, and metered-network upload prompts).
   */
  async *streamServerEvents(
    signal?: AbortSignal,
  ): AsyncGenerator<ServerPushEvent, void, void> {
    const resp = await this.fetchImpl(`${this.baseUrl}/api/v1/events/stream`, {
      method: "GET",
      headers: this.buildHeaders({ Accept: "text/event-stream" }),
      signal,
    });

    if (!resp.ok) {
      const errText = await resp.text().catch(() => "");
      throw new Error(`Animus event stream failed (${resp.status}): ${errText}`);
    }
    if (!resp.body) {
      throw new Error("Animus event stream response has no body");
    }

    const reader = resp.body.getReader();
    const decoder = new TextDecoder();
    let buffer = "";

    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        buffer += decoder.decode(value, { stream: true });

        let extracted = extractSseFrame(buffer);
        while (extracted) {
          buffer = extracted.rest;
          const parsed = parseSseJson<ServerPushEvent>(extracted.frame);
          if (parsed) {
            yield parsed;
          }
          extracted = extractSseFrame(buffer);
        }
      }

      buffer += decoder.decode();
      if (buffer.trim().length > 0) {
        const parsed = parseSseJson<ServerPushEvent>(buffer);
        if (parsed) {
          yield parsed;
        }
      }
    } finally {
      reader.releaseLock();
    }
  }

  // --- Distributed Capability Plugins (Global + Per-Node) ---

  async listPlugins(): Promise<PluginsOverviewResponse> {
    return this.jsonRequest("GET", "/api/v1/plugins");
  }

  async reloadPlugins(): Promise<PluginReloadResponse> {
    return this.jsonRequest("POST", "/api/v1/plugins/reload");
  }

  async patchPlugin(pluginId: string, patch: PluginPatch): Promise<PluginMutationResponse> {
    return this.jsonRequest("PATCH", `/api/v1/plugins/${encodeURIComponent(pluginId)}`, patch);
  }

  async importPlugin(sourceDir: string): Promise<PluginMutationResponse> {
    return this.jsonRequest("POST", "/api/v1/plugins/import", {
      source_dir: sourceDir,
    });
  }

  async deletePlugin(
    pluginId: string,
  ): Promise<{ plugin_id: string; removed_tools: string[]; cloud_sync_triggered: boolean }> {
    return this.jsonRequest("DELETE", `/api/v1/plugins/${encodeURIComponent(pluginId)}`);
  }

  private async jsonRequest<T>(method: string, path: string, body?: unknown): Promise<T> {
    const resp = await this.fetchImpl(`${this.baseUrl}${path}`, {
      method,
      headers: this.buildHeaders(
        body !== undefined ? { "Content-Type": "application/json" } : undefined,
      ),
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });

    const text = await resp.text();
    if (!resp.ok) {
      throw new Error(`Animus API ${method} ${path} failed (${resp.status}): ${text}`);
    }
    return JSON.parse(text) as T;
  }
}

function extractSseFrame(buffer: string): { frame: string; rest: string } | null {
  const lfIdx = buffer.indexOf("\n\n");
  const crlfIdx = buffer.indexOf("\r\n\r\n");
  if (lfIdx === -1 && crlfIdx === -1) return null;
  if (crlfIdx !== -1 && (lfIdx === -1 || crlfIdx < lfIdx)) {
    return { frame: buffer.slice(0, crlfIdx), rest: buffer.slice(crlfIdx + 4) };
  }
  return { frame: buffer.slice(0, lfIdx), rest: buffer.slice(lfIdx + 2) };
}

function parseSseFrame(frame: string): RuntimeStreamEvent | null {
  return parseSseJson<RuntimeStreamEvent>(frame);
}

function parseSseJson<T>(frame: string): T | null {
  const dataLines: string[] = [];
  for (const rawLine of frame.split("\n")) {
    const line = rawLine.replace(/\r$/, "");
    if (line.startsWith("data:")) {
      dataLines.push(line.slice(5).trimStart());
    }
  }
  if (dataLines.length === 0) return null;
  const payload = dataLines.join("\n").trim();
  if (!payload || payload === "[DONE]") return null;
  try {
    return JSON.parse(payload) as T;
  } catch {
    return null;
  }
}
