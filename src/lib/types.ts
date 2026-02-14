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

export type ProviderType = 'openai' | 'anthropic' | 'openrouter'

export interface ModelProvider {
  id: string
  name: string
  type: ProviderType
  api_key: string
  base_url?: string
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
  created_at: string
}

export interface ChatMessage {
  id: number
  role: 'user' | 'assistant' | 'system'
  content: string
  created_at: string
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

export type ChatStreamPhase = 'sending' | 'waiting' | 'responding'

export interface ChatDelta {
  conversation_id: number
  text?: string
  done?: boolean
  error?: string
  status?: ChatStreamPhase
  usage?: { input_tokens: number; output_tokens: number }
}

export interface BranchPoint {
  message_id: number
  branch_count: number
}

export interface ForkOpts {
  background?: boolean
}
