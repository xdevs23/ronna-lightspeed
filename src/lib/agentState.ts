import type { AgentState } from './types'

export const STATE_COLORS: Record<AgentState, string> = {
  idle: 'bg-on-bg-muted',
  processing: 'bg-accent animate-pulse',
  waiting_for_llm: 'bg-warning animate-pulse',
  executing_action: 'bg-success animate-pulse',
  shutting_down: 'bg-error',
}

export const STATE_LABELS: Record<AgentState, string> = {
  idle: 'Idle',
  processing: 'Thinking',
  waiting_for_llm: 'Calling LLM',
  executing_action: 'Running tool',
  shutting_down: 'Stopping',
}
