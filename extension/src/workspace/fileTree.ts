export type FileTreeRow =
  | { kind: "dir"; path: string; name: string; depth: number; collapsed: boolean }
  | { kind: "file"; path: string; name: string; depth: number };

export type FileTree = {
  rows: FileTreeRow[];
  directories: string[];
  files: string[];
};

type DirNode = {
  dirs: Map<string, DirNode>;
  files: { name: string; path: string }[];
};

function byName(a: string, b: string) {
  const lowerA = a.toLowerCase();
  const lowerB = b.toLowerCase();
  if (lowerA !== lowerB) return lowerA < lowerB ? -1 : 1;
  if (a !== b) return a < b ? -1 : 1;
  return 0;
}

function cleanPath(raw: string) {
  return raw.replace(/^\.\//, "").replace(/\/+$/, "");
}

export function filterFilePaths(paths: readonly string[], query: string): string[] {
  const tokens = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (tokens.length === 0) return [...paths];
  return paths.filter((path) => {
    const lower = path.toLowerCase();
    return tokens.every((token) => lower.includes(token));
  });
}

export function directoryPaths(paths: readonly string[]): string[] {
  const directories = new Set<string>();
  for (const raw of paths) {
    const parts = cleanPath(raw).split("/").filter(Boolean);
    for (let index = 1; index < parts.length; index += 1) {
      directories.add(parts.slice(0, index).join("/"));
    }
  }
  return [...directories].sort(byName);
}

export function buildFileTree(
  paths: readonly string[],
  collapsed: ReadonlySet<string>,
  filtering = false,
): FileTree {
  const root: DirNode = { dirs: new Map(), files: [] };
  for (const raw of paths) {
    const path = cleanPath(raw);
    const parts = path.split("/").filter(Boolean);
    if (parts.length === 0) continue;
    let node = root;
    for (let index = 0; index < parts.length - 1; index += 1) {
      const name = parts[index];
      if (name === undefined) continue;
      let child = node.dirs.get(name);
      if (!child) {
        child = { dirs: new Map(), files: [] };
        node.dirs.set(name, child);
      }
      node = child;
    }
    const name = parts[parts.length - 1];
    if (name !== undefined) node.files.push({ name, path });
  }

  const rows: FileTreeRow[] = [];
  const directories: string[] = [];
  const files: string[] = [];
  const walk = (node: DirNode, dirPath: string, depth: number) => {
    const dirs = [...node.dirs.entries()]
      .map(([name, child]) => ({
        name,
        path: dirPath ? `${dirPath}/${name}` : name,
        child,
      }))
      .sort((left, right) => byName(left.name, right.name));
    const entries = [...node.files].sort((left, right) => byName(left.name, right.name));
    for (const dir of dirs) {
      const isCollapsed = !filtering && collapsed.has(dir.path);
      directories.push(dir.path);
      rows.push({
        kind: "dir",
        path: dir.path,
        name: dir.name,
        depth,
        collapsed: isCollapsed,
      });
      if (!isCollapsed) walk(dir.child, dir.path, depth + 1);
    }
    for (const file of entries) {
      files.push(file.path);
      rows.push({ kind: "file", path: file.path, name: file.name, depth });
    }
  };
  walk(root, "", 0);
  return { rows, directories, files };
}
