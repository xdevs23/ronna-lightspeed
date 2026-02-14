import { invoke, Channel } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type {
  SessionInfo,
  SessionProfile,
  AgentMessage,
  AgentAction,
  StreamChunk,
  EscalationRequest,
  EscalationResponse,
  ModelProvider,
  TrackedProject,
  RoleDefinition,
  SkillDefinition,
  SessionState,
  Conversation,
  ChatMessage,
  ChatDelta,
  ModelInfo,
  ModelEntry,
  BranchPoint,
} from './types'

// --- Session commands ---

export const createSession = (projectPath: string) =>
  invoke<string>('create_session', { projectPath })

export const startSession = (sessionId: string, profileId: string, branch?: string) =>
  invoke<void>('start_session', { sessionId, profileId, branch: branch ?? null })

export const listProfiles = (projectPath: string) =>
  invoke<SessionProfile[]>('list_profiles', { projectPath })

export const destroySession = (sessionId: string) =>
  invoke<void>('destroy_session', { sessionId })

export const listSessions = () =>
  invoke<SessionInfo[]>('list_sessions')

// --- Git commands ---

export const listBranches = (projectPath: string) =>
  invoke<string[]>('list_branches', { projectPath })

// --- Project commands ---

export const listProjects = () =>
  invoke<TrackedProject[]>('list_projects')

export const addProject = (project: TrackedProject) =>
  invoke<void>('add_project', { project })

export const untrackProject = (projectId: string) =>
  invoke<void>('untrack_project', { projectId })

export const initProject = (path: string) =>
  invoke<void>('init_project', { path })

export const loadRoles = (projectPath: string) =>
  invoke<RoleDefinition[]>('load_roles', { projectPath })

export const loadSkills = (projectPath: string) =>
  invoke<SkillDefinition[]>('load_skills', { projectPath })

// --- Desktop hints ---

export const showWindowControls = () =>
  invoke<boolean>('show_window_controls')

// --- Provider commands ---

export const listProviders = () =>
  invoke<ModelProvider[]>('list_providers')

export const saveProvider = (provider: ModelProvider) =>
  invoke<void>('save_provider', { provider })

export const listModels = (providerId: string) =>
  invoke<ModelInfo[]>('list_models', { providerId })

export const deleteProvider = (providerId: string) =>
  invoke<void>('delete_provider', { providerId })

// --- Model commands ---

export const listAllModels = () =>
  invoke<ModelEntry[]>('list_all_models')

export const recentModels = (limit: number) =>
  invoke<ModelEntry[]>('recent_models', { limit })

export const frequentModels = (limit: number, excludeIds: number[]) =>
  invoke<ModelEntry[]>('frequent_models', { limit, excludeIds })

// --- Chat commands ---

export const createConversation = (entry: ModelEntry) =>
  invoke<Conversation>('create_conversation', {
    providerId: entry.provider_id,
    externalId: entry.external_id,
    displayName: entry.display_name,
    vendor: entry.vendor,
  })

export const listConversations = () =>
  invoke<Conversation[]>('list_conversations')

export const deleteConversation = (conversationId: number) =>
  invoke<void>('delete_conversation', { conversationId })

export const listMessages = (conversationId: number) =>
  invoke<ChatMessage[]>('list_messages', { conversationId })

export function sendChatMessage(
  conversationId: number,
  content: string,
  onDelta: (delta: ChatDelta) => void,
): Promise<number> {
  const channel = new Channel<ChatDelta>()
  channel.onmessage = onDelta
  return invoke<number>('send_chat_message', { conversationId, content, onDelta: channel })
}

export const forkConversation = (
  conversationId: number,
  messageId: number,
  entry?: ModelEntry,
) =>
  invoke<Conversation>('fork_conversation', {
    conversationId,
    messageId,
    providerId: entry?.provider_id ?? null,
    externalId: entry?.external_id ?? null,
    displayName: entry?.display_name ?? null,
    vendor: entry?.vendor ?? null,
  })

export const unlinkConversation = (conversationId: number) =>
  invoke<void>('unlink_conversation', { conversationId })

export const listBranchPoints = (conversationId: number) =>
  invoke<BranchPoint[]>('list_branch_points', { conversationId })

// --- Escalation commands ---

export const respondToEscalation = (response: EscalationResponse) =>
  invoke<void>('respond_to_escalation', { response })

// --- Event payload types ---

export interface SessionStateEvent {
  session_id: string
  state: SessionState
}

export interface AgentStatusEvent {
  session_id: string
  agent_id: string
  state: string
}

// --- Event listeners ---

export const onAgentMessage = (cb: (msg: AgentMessage) => void): Promise<UnlistenFn> =>
  listen<AgentMessage>('agent-message', (e) => cb(e.payload))

export const onAgentAction = (cb: (action: AgentAction) => void): Promise<UnlistenFn> =>
  listen<AgentAction>('agent-action', (e) => cb(e.payload))

export const onStreamChunk = (cb: (chunk: StreamChunk) => void): Promise<UnlistenFn> =>
  listen<StreamChunk>('stream-chunk', (e) => cb(e.payload))

export const onEscalationRequest = (cb: (req: EscalationRequest) => void): Promise<UnlistenFn> =>
  listen<EscalationRequest>('escalation-request', (e) => cb(e.payload))

export const onSessionState = (cb: (data: SessionStateEvent) => void): Promise<UnlistenFn> =>
  listen<SessionStateEvent>('session-state', (e) => cb(e.payload))

export const onAgentStatus = (cb: (data: AgentStatusEvent) => void): Promise<UnlistenFn> =>
  listen<AgentStatusEvent>('agent-status', (e) => cb(e.payload))

export const logFrontend = (tag: string, msg: string) =>
  invoke<void>('log_frontend', { tag, msg })
