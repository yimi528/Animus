export interface PublicLlmSettings {
  base_url: string;
  api_key_set: boolean;
  default_model: string;
}

export interface SandboxSettings {
  memory_limit_mb: number;
  default_timeout_ms: number;
  max_timeout_ms: number | null;
}

export interface BashSettings {
  default_wait_ms: number;
}

export type P2pRelayMode = "default" | "custom" | "disabled";

export interface P2pSettings {
  relay_mode: P2pRelayMode;
  relay_url: string | null;
  udp_port: number | null;
}

export interface PublicCloudSettings {
  sync_url: string | null;
  sync_token_set: boolean;
}

export interface PublicNodeConfig {
  device_id: string;
  workspace_root: string;
  llm: PublicLlmSettings;
  sandbox: SandboxSettings;
  bash: BashSettings;
  p2p: P2pSettings;
  cloud: PublicCloudSettings;
}

export interface NodeConfigPatch {
  device_id?: string;
  workspace_root?: string;
  llm?: {
    base_url?: string;
    api_key?: string;
    default_model?: string;
  };
  sandbox?: {
    memory_limit_mb?: number;
    default_timeout_ms?: number;
    max_timeout_ms?: number | null;
  };
  bash?: {
    default_wait_ms?: number;
  };
  p2p?: {
    relay_mode?: P2pRelayMode;
    relay_url?: string | null;
    udp_port?: number | null;
  };
  cloud?: {
    sync_url?: string | null;
    sync_token?: string | null;
  };
}

export interface CharacterConfig {
  character_id: string;
  display_name: string;
  base_instructions: string;
  model: string;
  max_steps?: number;
  max_recent_experiences?: number;
}

export interface CharacterPatch {
  display_name?: string;
  base_instructions?: string;
  model?: string;
  max_steps?: number;
  max_recent_experiences?: number;
}

export type MemoryLayerName = "self_identity" | "user_long_term" | "user_recent";

export interface CharacterMemorySnapshot {
  character_id: string;
  self_identity: { content: string; revision: number };
  user_long_term: { content: string; revision: number };
  user_recent: { content: string; revision: number };
}

export interface ExperienceSummary {
  experience_id: string;
  title: string | null;
  status: "active" | "completed";
  source_device_id: string;
  created_at: number;
  last_active_at: number;
  latest_checkpoint_id: string | null;
}

export type PeerScope = "capabilities" | "experience_pull" | "notify" | "rpc_tool";

export interface PeerRecord {
  peer_id: string;
  label: string;
  scopes: PeerScope[];
  added_at: number;
}

export interface NetworkIdentity {
  enabled: boolean;
  device_id: string;
  endpoint_id: string | null;
  endpoint_addr: unknown;
}

export interface ToolSpec {
  name: string;
  signature: string;
  description: string;
}

export interface CompactReference {
  kind: string;
  target: string;
  note?: string | null;
}

export type CompactOutcome =
  | { status: "skipped_no_uncovered_events" }
  | {
      status: "compacted";
      checkpoint_event_id: string;
      experience_id: string;
      previous_checkpoint_id: string | null;
      covered_count: number;
      references: CompactReference[];
      summary: string;
    };

export interface TurnOutcome {
  experience_id: string;
  steps_executed: number;
  final_message: string | null;
}

/** Semantic field tag for every streamed text chunk. */
export type StreamDeltaField =
  | "reasoning_summary"
  | "message"
  | "tool_arguments";

export type RuntimeStreamEvent =
  | {
      type: "turn_started";
      character_id: string;
      experience_id: string;
    }
  | {
      type: "delta";
      step: number;
      field: StreamDeltaField;
      item_id?: string;
      call_id?: string;
      delta: string;
    }
  | {
      type: "tool_started";
      step: number;
      call_id: string;
      tool_name: string;
      arguments_json: string;
    }
  | {
      type: "tool_finished";
      step: number;
      call_id: string;
      output: string;
      is_error: boolean;
    }
  | {
      type: "step_committed";
      step: number;
      event_id: string;
    }
  | {
      type: "turn_completed";
      experience_id: string;
      steps_executed: number;
      final_message: string | null;
    }
  | {
      type: "error";
      message: string;
    };
