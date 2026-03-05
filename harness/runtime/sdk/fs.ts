import { join, resolve, globToRegExp } from "@std/path";

/**
 * Read a file's text contents.
 * @param path - Absolute or relative path to the file.
 * @returns The full text content of the file.
 */
export async function read(path: string): Promise<string> {
  return await Deno.readTextFile(resolve(path));
}

/**
 * Write text to a file, creating parent directories as needed.
 * @param path - Absolute or relative path to the destination file.
 * @param content - Text content to write.
 */
export async function write(path: string, content: string): Promise<void> {
  const resolved = resolve(path);
  const parent = resolved.substring(0, resolved.lastIndexOf("/"));
  await Deno.mkdir(parent, { recursive: true }).catch(() => {});
  await Deno.writeTextFile(resolved, content);
}

/** Check if a path exists. */
export async function exists(path: string): Promise<boolean> {
  try {
    await Deno.stat(resolve(path));
    return true;
  } catch {
    return false;
  }
}

/** Get file/directory info. */
export async function stat(path: string): Promise<Deno.FileInfo> {
  return await Deno.stat(resolve(path));
}

/** Find files matching a glob pattern. */
export async function glob(pattern: string, root = "."): Promise<string[]> {
  const results: string[] = [];
  const re = globToRegExp(pattern, { extended: true, globstar: true });
  await walk(resolve(root), re, results);
  return results;
}

async function walk(
  dir: string,
  re: RegExp,
  results: string[],
): Promise<void> {
  for await (const entry of Deno.readDir(dir)) {
    const full = join(dir, entry.name);
    if (entry.isDirectory) {
      // Skip hidden dirs and common non-interesting dirs
      if (!entry.name.startsWith(".") && entry.name !== "node_modules") {
        await walk(full, re, results);
      }
    } else if (re.test(full)) {
      results.push(full);
    }
  }
}

/** List directory contents. */
export async function ls(path = "."): Promise<string[]> {
  const entries: string[] = [];
  for await (const entry of Deno.readDir(resolve(path))) {
    entries.push(entry.name);
  }
  return entries.sort();
}

/** Remove a file or directory. */
export async function remove(path: string): Promise<void> {
  await Deno.remove(resolve(path), { recursive: true });
}
