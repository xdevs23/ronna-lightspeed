import { proxyCall } from "./proxy.ts";

/** Get completions at a position in a file. */
export async function completions(
  file: string,
  line: number,
  character: number,
): Promise<string[]> {
  return (await proxyCall("lsp.completions", {
    file,
    line,
    character,
  })) as string[];
}

/** Get signature/type info for a symbol. */
export async function signature(
  file: string,
  line: number,
  character: number,
): Promise<string | null> {
  return (await proxyCall("lsp.signature", {
    file,
    line,
    character,
  })) as string | null;
}

/** Get hover documentation for a symbol. */
export async function hover(
  file: string,
  line: number,
  character: number,
): Promise<string | null> {
  return (await proxyCall("lsp.hover", { file, line, character })) as
    | string
    | null;
}

/** Find references to a symbol. */
export async function references(
  file: string,
  line: number,
  character: number,
): Promise<Array<{ file: string; line: number; character: number }>> {
  return (await proxyCall("lsp.references", {
    file,
    line,
    character,
  })) as Array<{ file: string; line: number; character: number }>;
}

/** Go to definition of a symbol. */
export async function definition(
  file: string,
  line: number,
  character: number,
): Promise<{ file: string; line: number; character: number } | null> {
  return (await proxyCall("lsp.definition", {
    file,
    line,
    character,
  })) as { file: string; line: number; character: number } | null;
}

/** List all symbols in a document. */
export async function documentSymbols(
  file: string,
): Promise<Array<{ name: string; kind: string; line: number }>> {
  return (await proxyCall("lsp.documentSymbols", { file })) as Array<{
    name: string;
    kind: string;
    line: number;
  }>;
}
