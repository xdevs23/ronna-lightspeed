import { invoke, Channel } from '@tauri-apps/api/core'
import type {
  SessionInfo,
  SessionProfile,
  ProviderInstance,
  TrackedProject,
  RoleDefinition,
  SkillDefinition,
  Conversation,
  Block,
  BusEvent,
  ModelInfo,
  ModelEntry,
  BranchPoint,
  InputBlock,
  DraftBlock,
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

// --- Provider commands (module architecture) ---

export const probeProvider = <T = Record<string, unknown>>(typeId: string) =>
  invoke<T>('probe_provider', { typeId })

export const listProviderInstances = () =>
  invoke<ProviderInstance[]>('list_provider_instances')

export const getProviderConfig = (providerId: string) =>
  invoke<unknown>('get_provider_config', { providerId })

export const saveProviderConfig = (providerId: string, config: unknown) =>
  invoke<void>('save_provider_config', { providerId, config })

export const saveProviderInstance = (
  id: string,
  typeId: string,
  name: string,
  config: unknown,
) => invoke<void>('save_provider_instance', { id, typeId, name, config })

export const deleteProviderInstance = (providerId: string) =>
  invoke<void>('delete_provider_instance', { providerId })

export const listModels = (providerId: string) =>
  invoke<ModelInfo[]>('list_models', { providerId })

export function providerPreflight(
  providerId: string,
  onProgress: (msg: string) => void,
): Promise<void> {
  const channel = new Channel<string>()
  channel.onmessage = onProgress
  return invoke<void>('provider_preflight', { providerId, onProgress: channel })
}

export const startProviderAuth = (providerType: string, config: unknown) =>
  invoke<Record<string, unknown>>('start_provider_auth', { providerType, config })

export const pollProviderAuth = (providerType: string, config: unknown, pollData: unknown) =>
  invoke<Record<string, unknown>>('poll_provider_auth', { providerType, config, pollData })

// --- Search provider commands ---

export const listSearchProviders = () =>
  invoke<import('./types').SearchProviderEntry[]>('list_search_providers')

export const listSearchProviderConfigs = () =>
  invoke<import('./types').SearchProviderRow[]>('list_search_provider_configs')

export const saveSearchProvider = (
  id: string,
  providerType: string,
  name: string,
  apiKey: string | null,
) => invoke<void>('save_search_provider', { id, providerType, name, apiKey })

export const deleteSearchProvider = (id: string) =>
  invoke<void>('delete_search_provider', { id })

// --- Model commands ---

export const listAllModels = () =>
  invoke<ModelEntry[]>('list_all_models')

export const recentModels = (limit: number) =>
  invoke<ModelEntry[]>('recent_models', { limit })

export const frequentModels = (limit: number, excludeIds: number[]) =>
  invoke<ModelEntry[]>('frequent_models', { limit, excludeIds })

// --- Chat commands ---

export const createConversation = (entry: ModelEntry) =>
  invoke<number>('create_conversation', {
    providerId: entry.provider_id,
    externalId: entry.external_id,
    displayName: entry.display_name,
    vendor: entry.vendor,
  })

export const listConversations = () =>
  invoke<Conversation[]>('list_conversations')

export const deleteConversation = (conversationId: number) =>
  invoke<void>('delete_conversation', { conversationId })

export const setConversationSearchProvider = (conversationId: number, key: string | null) =>
  invoke<void>('set_conversation_search_provider', { conversationId, key })

export const setConversationReasoning = (conversationId: number, reasoning: string | null) =>
  invoke<void>('set_conversation_reasoning', { conversationId, reasoning })

export const listBlocks = (conversationId: number) =>
  invoke<Block[]>('list_blocks', { conversationId })

export const renderConversation = (conversationId: number) =>
  invoke<string>('render_conversation', { conversationId })

export const findBlock = (blockId: number) =>
  invoke<Block | null>('find_block', { blockId })

export const appendUserMessage = (conversationId: number, blocks: InputBlock[]) =>
  invoke<void>('append_user_message', { conversationId, blocks })

export const saveDraft = (conversationId: number, blocks: InputBlock[]) =>
  invoke<void>('save_draft', { conversationId, blocks })

export const loadDraft = (conversationId: number) =>
  invoke<DraftBlock[]>('load_draft', { conversationId })

export const promoteDraft = (conversationId: number) =>
  invoke<void>('promote_draft', { conversationId })

export const forkConversation = (
  conversationId: number,
  blockId: number,
  entry?: ModelEntry,
  searchProviderKey?: string | null,
  reasoning?: string | null,
) =>
  invoke<void>('fork_conversation', {
    conversationId,
    blockId,
    providerId: entry?.provider_id ?? null,
    externalId: entry?.external_id ?? null,
    displayName: entry?.display_name ?? null,
    vendor: entry?.vendor ?? null,
    searchProviderKey: searchProviderKey !== undefined
      ? (searchProviderKey ?? '')  // null → empty string = clear
      : null,                      // undefined → null = inherit from source
    reasoning: reasoning !== undefined
      ? (reasoning ?? '')          // null → empty string = defer to default
      : null,                      // undefined → null = inherit from source
  })

export const forkAndSend = (opts: {
  conversationId: number
  blockId: number
  edit?: InputBlock[]
  newThread?: boolean
  entry?: ModelEntry
}) =>
  invoke<void>('fork_and_send', {
    conversationId: opts.conversationId,
    blockId: opts.blockId,
    edit: opts.edit ?? null,
    newThread: opts.newThread ?? null,
    providerId: opts.entry?.provider_id ?? null,
    externalId: opts.entry?.external_id ?? null,
    displayName: opts.entry?.display_name ?? null,
    vendor: opts.entry?.vendor ?? null,
  })

export const unlinkConversation = (conversationId: number) =>
  invoke<void>('unlink_conversation', { conversationId })

export const listBranchPoints = (conversationId: number) =>
  invoke<BranchPoint[]>('list_branch_points', { conversationId })

// --- Conversation state commands ---

export const interruptConversation = (conversationId: number) =>
  invoke<void>('interrupt_conversation', { conversationId })

export const unlatchConversation = (conversationId: number) =>
  invoke<void>('unlatch_conversation', { conversationId })

export const unlatchAll = () =>
  invoke<void>('unlatch_all')

// --- Event bus ---

export function subscribeEventBus(handler: (event: BusEvent) => void): Promise<void> {
  const channel = new Channel<BusEvent>()
  channel.onmessage = handler
  return invoke<void>('subscribe_event_bus', { channel })
}

export const logFrontend = (tag: string, msg: string) =>
  invoke<void>('log_frontend', { tag, msg })
