import type { AgentState } from './types'

export const STATE_COLORS: Record<AgentState, string> = {
  idle: 'bg-text-muted',
  processing: 'bg-ronna-500 animate-pulse',
  waiting_for_llm: 'bg-amber-400 animate-pulse',
  executing_action: 'bg-emerald-400 animate-pulse',
  shutting_down: 'bg-red-400',
}

export const STATE_LABELS: Record<AgentState, string> = {
  idle: 'Idle',
  processing: 'Thinking',
  waiting_for_llm: 'Calling LLM',
  executing_action: 'Running tool',
  shutting_down: 'Stopping',
}
