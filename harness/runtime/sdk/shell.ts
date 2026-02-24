export interface ShellResult {
  stdout: string;
  stderr: string;
  code: number;
}

/** Run a shell command and return its output. */
export async function run(
  command: string,
  opts: { cwd?: string; timeout?: number } = {},
): Promise<ShellResult> {
  const cmd = new Deno.Command("sh", {
    args: ["-c", command],
    cwd: opts.cwd,
    stdout: "piped",
    stderr: "piped",
  });

  const abortController = new AbortController();
  let timedOut = false;

  const timer = opts.timeout
    ? setTimeout(() => {
        timedOut = true;
        abortController.abort();
      }, opts.timeout)
    : undefined;

  try {
    const child = cmd.spawn();
    const output = await child.output();

    const decoder = new TextDecoder();
    const result: ShellResult = {
      stdout: decoder.decode(output.stdout),
      stderr: decoder.decode(output.stderr),
      code: output.code,
    };

    if (timedOut) {
      result.stderr += `\n[timed out after ${opts.timeout}ms]`;
      result.code = -1;
    }

    return result;
  } finally {
    if (timer) clearTimeout(timer);
  }
}
