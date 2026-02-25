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

export type StopReason = 'end_turn' | 'tool_use' | 'max_tokens'

export interface EscalationRequest {
  id: string
  agent_id: string
  session_id: string
  kind: EscalationKind
  reason: string
}

export type EscalationKind =
  | { type: 'network' }
  | { type: 'read_path'; path: string }
  | { type: 'write_path'; path: string }

export interface EscalationResponse {
  request_id: string
  approved: boolean
}

export type ProviderType = 'anthropic' | 'openai' | 'openrouter' | 'claude_code'

// Minimal shared registry row — just identity, no config
export interface ProviderInstance {
  id: string
  type: ProviderType
  name: string
  subtitle?: string | null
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
  title_volatile: boolean
  model: ConversationModel
  created_at: string
}

// --- Blocks ---

export type Block =
  | { type: 'text'; id: number; content: string }
  | { type: 'quote'; id: number; quoted_message_id: number; substring_start: number; substring_end: number; text: string }
  | { type: 'code'; id: number; language: string | null; content: string }
  | { type: 'tool_call'; id: number; tool_call_id: string; name: string; input: string }
  | { type: 'tool_result'; id: number; tool_call_id: string; content: string }
  | { type: 'thinking'; id: number; title: string | null; content: string }

export type MessageStatus =
  | 'staged' | 'sending' | 'sent'
  | 'created' | 'waiting_for_response' | 'receiving_response' | 'complete'

export interface ChatMessage {
  id: number
  role: 'user' | 'assistant' | 'system'
  status: MessageStatus
  progress_status: string | null
  progress_subtitle: string | null
  stop_reason: string | null
  blocks: Block[]
  created_at: string
}

/** Concatenate all text-bearing blocks into a single string. */
export function textContent(msg: ChatMessage): string {
  return msg.blocks
    .filter((b): b is Extract<Block, { type: 'text' | 'code' | 'thinking' | 'tool_result' }> =>
      b.type === 'text' || b.type === 'code' || b.type === 'thinking' || b.type === 'tool_result',
    )
    .map((b) => b.content)
    .join('')
}

export interface ModelInfo {
  id: string
  name: string
  vendor: string
}

export interface ModelEntry {
  id?: number
  external_id: string
  display_name: string
  vendor: string
  provider_id: string
  provider_name: string
}

// --- Event bus ---

export type TurnOutcome = 'complete' | 'tool_use' | 'max_tokens' | 'interrupted' | { error: string }

export type ChatStreamPhase = 'sending' | 'waiting' | 'responding'

export type BusEvent = { seq: number; ts: number } & (
  | { type: 'message_created'; conversation_id: number; message_id: number }
  | { type: 'message_status'; conversation_id: number; message_id: number; status: MessageStatus }
  | { type: 'title_updated'; conversation_id: number; title: string }
  | { type: 'text_block_start'; conversation_id: number; message_id: number }
  | { type: 'text_delta'; conversation_id: number; message_id: number; text: string }
  | { type: 'thinking_block_start'; conversation_id: number; message_id: number }
  | { type: 'thinking_delta'; conversation_id: number; message_id: number; text: string }
  | { type: 'thinking_block_done'; conversation_id: number; message_id: number }
  | { type: 'stream_done'; conversation_id: number; message_id: number; usage?: { input_tokens: number; output_tokens: number } }
  | { type: 'stream_error'; conversation_id: number; error: string }
  // Intent events (IPC → reactor)
  | { type: 'draft_promoted'; conversation_id: number }
  | { type: 'message_appended'; conversation_id: number; blocks: InputBlock[] }
  | { type: 'interrupt_requested'; conversation_id: number }
  | { type: 'unlatch_requested'; conversation_id: number }
  | { type: 'unlatch_all' }
  // Lattice events (reactive pipeline)
  | { type: 'code_exec_requested'; conversation_id: number; exec_id: number }
  | { type: 'code_exec_completed'; conversation_id: number; exec_id: number }
  | { type: 'turn_requested'; conversation_id: number }
  | { type: 'turn_finished'; conversation_id: number; outcome: TurnOutcome }
)

export interface BranchPoint {
  message_id: number
  branch_count: number
}

export interface ForkOpts {
  background?: boolean
}

// --- Input blocks (frontend → backend) ---

export type InputBlock =
  | { type: 'text'; content: string }
  | { type: 'quote'; quoted_message_id: number; substring_start: number; substring_end: number }

// --- Draft blocks (backend → frontend, with resolved content) ---

export type DraftBlock =
  | { type: 'text'; content: string }
  | { type: 'quote'; quoted_message_id: number; substring_start: number; substring_end: number; text: string }
