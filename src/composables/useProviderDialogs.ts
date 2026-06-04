import type { Component } from 'vue'
import { shallowRef } from 'vue'

// Registry of provider-specific dialog components.
// Key format: `${providerType}:${dialogType}` (e.g. 'kimi-for-coding:auth')
const registry = shallowRef(new Map<string, Component>())

export function registerProviderDialog(providerType: string, dialogType: string, component: Component) {
  const key = `${providerType}:${dialogType}`
  const next = new Map(registry.value)
  next.set(key, component)
  registry.value = next
}

export function getProviderDialog(providerType: string, dialogType: string): Component | undefined {
  return registry.value.get(`${providerType}:${dialogType}`)
}
