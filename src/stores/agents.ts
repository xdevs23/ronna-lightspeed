import { defineStore } from 'pinia'
import { ref, computed } from 'vue'
import type { AgentMessage, AgentAction, StreamChunk, AgentState } from '@/lib/types'

export interface AgentInfo {
  id: string
  role: string
  state: AgentState
}

export interface ActivityEntry {
  id: string
  type: 'message' | 'action' | 'stream'
  timestamp: string
  agentId: string
  data: AgentMessage | AgentAction | StreamChunk
}

export const useAgentsStore = defineStore('agents', () => {
  const agents = ref<Map<string, Map<string, AgentInfo>>>(new Map())
  const activity = ref<Map<string, ActivityEntry[]>>(new Map())
  const streamBuffers = ref<Map<string, string>>(new Map())

  function agentsForSession(sessionId: string) {
    return Array.from(agents.value.get(sessionId)?.values() ?? [])
  }

  function activityForSession(sessionId: string) {
    return activity.value.get(sessionId) ?? []
  }

  function currentStreamText(agentId: string) {
    return streamBuffers.value.get(agentId) ?? ''
  }

  function addMessage(msg: AgentMessage) {
    pushActivity(msg.session_id, {
      id: crypto.randomUUID(),
      type: 'message',
      timestamp: msg.timestamp,
      agentId: msg.from,
      data: msg,
    })
  }

  function addAction(action: AgentAction) {
    pushActivity(action.session_id, {
      id: crypto.randomUUID(),
      type: 'action',
      timestamp: action.timestamp,
      agentId: action.agent_id,
      data: action,
    })
  }

  function handleStreamChunk(chunk: StreamChunk) {
    if (chunk.event.type === 'text_delta') {
      const current = streamBuffers.value.get(chunk.agent_id) ?? ''
      streamBuffers.value.set(chunk.agent_id, current + chunk.event.text)
    } else if (chunk.event.type === 'message_end') {
      const text = streamBuffers.value.get(chunk.agent_id)
      if (text) {
        pushActivity(chunk.session_id, {
          id: crypto.randomUUID(),
          type: 'stream',
          timestamp: new Date().toISOString(),
          agentId: chunk.agent_id,
          data: chunk,
        })
        streamBuffers.value.delete(chunk.agent_id)
      }
    }
  }

  function handleAgentStatus(data: { session_id: string; agent_id: string; state: string }) {
    if (!agents.value.has(data.session_id)) {
      agents.value.set(data.session_id, new Map())
    }
    const sessionAgents = agents.value.get(data.session_id)!
    const existing = sessionAgents.get(data.agent_id)
    sessionAgents.set(data.agent_id, {
      id: data.agent_id,
      role: existing?.role ?? data.agent_id.replace(/-\d+$/, ''),
      state: data.state as AgentState,
    })
  }

  function pushActivity(sessionId: string, entry: ActivityEntry) {
    if (!activity.value.has(sessionId)) {
      activity.value.set(sessionId, [])
    }
    activity.value.get(sessionId)!.push(entry)
  }

  return {
    agents,
    activity,
    streamBuffers,
    agentsForSession,
    activityForSession,
    currentStreamText,
    addMessage,
    addAction,
    handleStreamChunk,
    handleAgentStatus,
  }
})
