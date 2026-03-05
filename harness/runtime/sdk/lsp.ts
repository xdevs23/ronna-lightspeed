import { proxyCall } from "./proxy.ts";

export interface InspectResult {
  name: string;
  kind: string;
  file: string;
  line: number;
  docs: string;
}

export async function inspect(name: string): Promise<InspectResult | null> {
  return (await proxyCall("lsp.inspect", { name })) as InspectResult | null;
}
