import { proxyCall } from "./proxy.ts";

/** Send a message to a specific agent. */
export async function send(
  to: string,
  content: string,
): Promise<void> {
  await proxyCall("agent.send", { to, content });
}

/** Broadcast a message to all agents. */
export async function broadcast(content: string): Promise<void> {
  await proxyCall("agent.broadcast", { content });
}
