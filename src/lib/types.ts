export interface SessionConfig {
  project_path: string
}

export interface RoleDefinition {
  name: string
  count: number
  model?: string
  authority: number
  instructions?: { system: string }
  skills: string[]
}

export interface SessionInfo {
  id: string
  state: SessionState
  project_path: string
  branch: string | null
  agent_count: number
}

export type SessionState = 'draft' | 'running' | 'shutting_down' | 'stopped'

export interface AgentStatus {
  id: string
  role: string
  state: AgentState
}

export type AgentState =
  | 'idle'
  | 'processing'
  | 'waiting_for_llm'
  | 'executing_action'
  | 'shutting_down'

export interface AgentMessage {
  session_id: string
  from: string
  to: string | 'broadcast'
  content: string
  timestamp: string
}

export interface AgentAction {
  session_id: string
  agent_id: string
  action: string
  params: Record<string, unknown>
  result?: ActionResult
  timestamp: string
}

export type ActionResult =
  | { status: 'success'; data: unknown }
  | { status: 'error'; code: string; message: string }

export interface StreamChunk {
  session_id: string
  agent_id: string
  event: StreamEvent
}

export type StreamEvent =
  | { type: 'text_delta'; text: string }
  | { type: 'tool_use_start'; id: string; name: string }
  | { type: 'tool_use_input_delta'; json: string }
  | { type: 'tool_use_end' }
  | { type: 'message_end'; usage: Usage; stop_reason: StopReason }

export interface Usage {
  input_tokens: number
  output_tokens: number
}

export type StopReason = 'end_turn' | 'tool_use' | 'max_tokens' | 'content_filter'

export type ProviderType = 'anthropic' | 'openai' | 'openrouter' | 'mistral' | 'kimi-for-coding' | 'claude_code'

// Minimal shared registry row — just identity, no config
export interface ProviderInstance {
  id: string
  type: ProviderType
  name: string
  subtitle?: string | null
}

// --- Search providers ---

export type SearchProviderType = 'serper' | 'langsearch'

export interface SearchProviderRow {
  id: string
  provider_type: SearchProviderType
  name: string
  api_key: string | null
}

export interface SearchProviderEntry {
  key: string
  display_name: string
  provider_type: string
  dedicated: boolean
  requires_config: boolean
}

// HTTP provider config (Anthropic, OpenAI, OpenRouter)
export interface HttpProviderConfig {
  api_key: string
  base_url?: string | null
}

// Claude Code provider config
export type ClaudeCodeSource = 'auto_detect' | 'nix_flake' | 'absolute_path'
export type ClaudeCodeAuthStatus = 'authenticated' | 'not_authenticated' | 'cli_not_found'

export interface ClaudeCodeConfig {
  source: ClaudeCodeSource
  flake_url?: string | null
  binary_path?: string | null
  use_subscription: boolean
  api_key?: string | null
  auth_status?: ClaudeCodeAuthStatus
}

// Kimi provider config (OAuth-based)
export interface KimiConfig {
  base_url?: string | null
  access_token?: string | null
  refresh_token?: string | null
  expires_at?: number | null
}

export interface ClaudeCodeProbe {
  cli_path: string | null
  nix_available: boolean
  auth_status: ClaudeCodeAuthStatus
}


export interface SkillDefinition {
  name: string
  description: string
  instructions: string
  script?: string
}

export interface TrackedProject {
  id: string
  name: string
  path: string
}

export interface SessionProfile {
  id: string
  name: string
  description: string
  source: 'project' | 'builtin'
  agents: { name: string; count: number }[]
}

export type Theme = 'light' | 'dark' | 'system'

export interface ConversationModel {
  id: number
  external_id: string
  display_name: string
  vendor: string
  provider_id: string
  provider_name: string
}

export interface Conversation {
  id: number
  parent_id: number | null
  title: string | null
  model: ConversationModel
  search_provider_key: string | null
  reasoning: string | null
  created_at: string
}

// --- Blocks ---

export type Role = 'user' | 'assistant' | 'system' | 'tool'

interface BlockBase {
  id: number
  role?: Role
  created_at: string
}

export type Block = BlockBase & (
  | { type: 'text'; content: string }
  | { type: 'quote'; start_block_id: number; start_pos: number; end_block_id: number; end_pos: number; text: string }
  | { type: 'code'; language: string | null; content: string }
  | { type: 'tool_call'; tool_call_id: string; name: string; input: string }
  | { type: 'streaming_tool_call'; tool_call_id: string; name: string; input: string }
  | { type: 'tool_result'; tool_call_id: string; content: string }
  | { type: 'tool_error'; tool_call_id: string; error: string }
  // `summary` is the display-only reasoning-summary channel — providers that
  // stream a lossy summary instead of verbatim reasoning fill it while
  // `content` stays empty. Presence/absence of content discriminates the two
  // ThinkingBlock treatments; never the provider name.
  | { type: 'thinking'; content: string; summary?: string }
  | { type: 'streaming_thinking'; content: string; summary?: string }
  | { type: 'status'; status: string; subtitle: string | null }
  | { type: 'streaming'; content: string }
  | { type: 'tool_activity'; tool_call_block_id: number; activity_type: string; query?: string }
  | { type: 'search_result'; activity_block_id: number; title: string; url: string; snippet?: string }
  | { type: 'search_complete'; activity_block_id: number }
  // Ledger-true calendar line for the model; not rendered (timestamps
  // already convey dates in the UI).
  | { type: 'date_marker'; date: string }
)

/** A visual grouping of contiguous blocks sharing the same role. */
export interface BlockGroup {
  role?: Role
  blocks: Block[]
}

/** Group a flat list of blocks into visual message groups by role. */
export function groupBlocks(blocks: Block[]): BlockGroup[] {
  const groups: BlockGroup[] = []
  for (const block of blocks) {
    const last = groups[groups.length - 1]
    if (last && last.role === block.role) {
      last.blocks.push(block)
    } else {
      groups.push({ role: block.role, blocks: [block] })
    }
  }
  return groups
}

/** Concatenate all text-bearing blocks into a single string. */
export function textContent(blocks: Block[]): string {
  return blocks
    .filter((b): b is Extract<Block, { type: 'text' | 'code' | 'thinking' | 'tool_result' }> =>
      b.type === 'text' || b.type === 'code' || b.type === 'thinking' || b.type === 'tool_result',
    )
    .map((b) => b.content)
    .join('')
}

/** One selectable reasoning-effort level a model accepts. */
export interface ReasoningLevel {
  key: string
  label: string
  hint?: string
}

/** Reasoning levels a model accepts, reported by its provider. Empty = none. */
export interface ReasoningCapability {
  levels: ReasoningLevel[]
  default?: string
}

export interface ModelInfo {
  id: string
  name: string
  vendor: string
  reasoning?: ReasoningCapability
}

export interface ModelEntry {
  id?: number
  external_id: string
  display_name: string
  vendor: string
  provider_id: string
  provider_name: string
  reasoning?: ReasoningCapability
}

// --- Event bus ---

export interface StreamStatus {
  label: string
  subtitle: string | null
}

export type BusEvent = { seq: number; ts: number } & (
  | { type: 'conversation_created'; conversation_id: number }
  | { type: 'title_updated'; conversation_id: number; title: string }
  // Streaming plane (ephemeral, not persisted)
  | { type: 'stream_status'; conversation_id: number; label: string; subtitle: string | null }
  | { type: 'stream_done'; conversation_id: number; usage?: { input_tokens: number; output_tokens: number }; stop_reason?: StopReason }
  | { type: 'stream_error'; conversation_id: number; error: string }
  | { type: 'stream_closed'; conversation_id: number }
  // Data plane (DB → frontend re-fetch)
  | { type: 'blocks_changed'; conversation_id: number; block_id: number }
  // Intent events (IPC → reactor)
  | { type: 'draft_promoted'; conversation_id: number }
  | { type: 'blocks_appended'; conversation_id: number; blocks: InputBlock[] }
  | { type: 'interrupt_requested'; conversation_id: number }
  | { type: 'unlatch_requested'; conversation_id: number }
  | { type: 'unlatch_all' }
  // State plane (backend state → frontend)
  | { type: 'conversation_state'; conversation_id: number; latched: boolean; work_due: boolean }
  // Settings plane (global notifications)
  | { type: 'conversations_changed' }
  | { type: 'providers_changed' }
  | { type: 'search_providers_changed' }
)

export interface BranchPoint {
  block_id: number
  branch_count: number
}

// --- Input blocks (frontend → backend) ---

export type InputBlock =
  | { type: 'text'; content: string }
  | { type: 'quote'; start_block_id: number; start_pos: number; end_block_id: number; end_pos: number }

// --- Draft blocks (backend → frontend, with resolved content) ---

export type DraftBlock =
  | { type: 'text'; content: string }
  | { type: 'quote'; start_block_id: number; start_pos: number; end_block_id: number; end_pos: number; text: string }
