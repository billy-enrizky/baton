import { highlightCode } from "./markdown";

export type FileIconKind =
  | "code"
  | "text"
  | "docs"
  | "image"
  | "table"
  | "config"
  | "lock"
  | "file";

const MAX_HIGHLIGHT_CHARS = 60_000;

const LANGUAGE_BY_EXTENSION: Record<string, string> = {
  ts: "typescript",
  tsx: "typescript",
  mts: "typescript",
  cts: "typescript",
  js: "javascript",
  jsx: "javascript",
  mjs: "javascript",
  cjs: "javascript",
  rs: "rust",
  py: "python",
  pyi: "python",
  json: "json",
  jsonc: "json",
  ipynb: "json",
  toml: "ini",
  ini: "ini",
  cfg: "ini",
  conf: "ini",
  yaml: "yaml",
  yml: "yaml",
  sh: "bash",
  bash: "bash",
  zsh: "bash",
  diff: "diff",
  patch: "diff",
  md: "markdown",
  mdx: "markdown",
  css: "css",
  scss: "css",
  less: "css",
  html: "xml",
  htm: "xml",
  xml: "xml",
  svg: "xml",
  vue: "xml",
  svelte: "xml",
  go: "go",
  java: "java",
  c: "c",
  h: "c",
  cpp: "cpp",
  cc: "cpp",
  cxx: "cpp",
  hpp: "cpp",
  cs: "csharp",
  kt: "kotlin",
  kts: "kotlin",
  swift: "swift",
  rb: "ruby",
  php: "php",
  lua: "lua",
  sql: "sql",
};

const CODE_EXTENSIONS = new Set([
  "ts",
  "tsx",
  "mts",
  "cts",
  "js",
  "jsx",
  "mjs",
  "cjs",
  "rs",
  "py",
  "pyi",
  "go",
  "java",
  "c",
  "h",
  "cpp",
  "cc",
  "cxx",
  "hpp",
  "cs",
  "kt",
  "kts",
  "swift",
  "rb",
  "php",
  "lua",
  "sql",
  "sh",
  "bash",
  "zsh",
  "css",
  "scss",
  "less",
  "html",
  "htm",
  "xml",
  "vue",
  "svelte",
  "jsx",
]);

const DOC_EXTENSIONS = new Set(["md", "mdx", "rst", "adoc", "tex"]);
const TEXT_EXTENSIONS = new Set(["txt", "log", "text", "rtf"]);
const IMAGE_EXTENSIONS = new Set(["png", "jpg", "jpeg", "gif", "webp", "ico", "bmp", "avif"]);
const TABLE_EXTENSIONS = new Set(["csv", "tsv"]);

const LOCK_FILES = new Set([
  "package-lock.json",
  "bun.lock",
  "bun.lockb",
  "yarn.lock",
  "pnpm-lock.yaml",
  "cargo.lock",
  "poetry.lock",
  "gemfile.lock",
  "composer.lock",
  "uv.lock",
  "flake.lock",
]);

const CONFIG_FILES = new Set([
  "package.json",
  "tsconfig.json",
  "cargo.toml",
  "pyproject.toml",
  "requirements.txt",
  "go.mod",
  "go.sum",
  "dockerfile",
  "makefile",
  "gnumakefile",
  "justfile",
  "biome.json",
  "ruff.toml",
  ".gitignore",
  ".gitattributes",
  ".editorconfig",
  ".npmrc",
  ".nvmrc",
  ".env",
]);

const CONFIG_PREFIXES = [
  "tsconfig.",
  "vite.config.",
  "vitest.config.",
  "eslint.config.",
  "prettier.config.",
  "babel.config.",
  "postcss.config.",
  "tailwind.config.",
  "playwright.config.",
  "wrangler.",
  ".eslintrc",
  ".prettierrc",
  ".env.",
];

export function fileBaseName(path: string) {
  const parts = path.split("/");
  return parts[parts.length - 1] ?? path;
}

export function fileExtension(path: string) {
  const name = fileBaseName(path).toLowerCase();
  const dot = name.lastIndexOf(".");
  if (dot <= 0 || dot === name.length - 1) return "";
  return name.slice(dot + 1);
}

export function fileIconKind(path: string): FileIconKind {
  const name = fileBaseName(path).toLowerCase();
  const extension = fileExtension(path);
  if (LOCK_FILES.has(name) || extension === "lock") return "lock";
  if (
    CONFIG_FILES.has(name) ||
    CONFIG_PREFIXES.some((prefix) => name.startsWith(prefix))
  ) {
    return "config";
  }
  if (IMAGE_EXTENSIONS.has(extension)) return "image";
  if (TABLE_EXTENSIONS.has(extension)) return "table";
  if (DOC_EXTENSIONS.has(extension)) return "docs";
  if (CODE_EXTENSIONS.has(extension)) return "code";
  if (TEXT_EXTENSIONS.has(extension)) return "text";
  return "file";
}

export function isMarkdownPath(path: string) {
  const extension = fileExtension(path);
  return extension === "md" || extension === "mdx";
}

export function languageForPath(path: string): string | null {
  const name = fileBaseName(path).toLowerCase();
  if (name === "dockerfile") return "dockerfile";
  if (name === "makefile" || name === "gnumakefile") return "makefile";
  return LANGUAGE_BY_EXTENSION[fileExtension(path)] ?? null;
}

export function fileLines(text: string): string[] {
  if (text === "") return [];
  const body = text.endsWith("\n") ? text.slice(0, -1) : text;
  return body.split("\n");
}

export function fileLineCount(text: string) {
  return fileLines(text).length;
}

export function formatFileSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "";
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  const units = ["KB", "MB", "GB"];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit++;
  }
  const rounded = value >= 10 ? `${Math.round(value)}` : value.toFixed(1).replace(/\.0$/, "");
  return `${rounded} ${units[unit]}`;
}

export function escapeHtml(text: string) {
  return text.replace(/[&<>"']/g, (character) => {
    switch (character) {
      case "&":
        return "&amp;";
      case "<":
        return "&lt;";
      case ">":
        return "&gt;";
      case '"':
        return "&quot;";
      default:
        return "&#39;";
    }
  });
}

export function splitHighlightedLines(html: string): string[] {
  const lines: string[] = [];
  const stack: string[] = [];
  let current = "";
  const pattern = /<span[^>]*>|<\/span>|\n|[^<\n]+/g;
  let match: RegExpExecArray | null;
  while ((match = pattern.exec(html)) !== null) {
    const token = match[0];
    if (token === "\n") {
      current += stack
        .slice()
        .reverse()
        .map(() => "</span>")
        .join("");
      lines.push(current);
      current = stack.join("");
    } else if (token.startsWith("</span")) {
      stack.pop();
      current += token;
    } else if (token.startsWith("<span")) {
      stack.push(token);
      current += token;
    } else {
      current += token;
    }
  }
  lines.push(current);
  return lines;
}

export function buildFileViewHtml(text: string, language: string | null): string {
  const lines = fileLines(text);
  if (lines.length === 0) return "";
  const body = lines.join("\n");
  const highlighted =
    body.length <= MAX_HIGHLIGHT_CHARS ? highlightCode(body, language) : null;
  const rendered = highlighted !== null ? splitHighlightedLines(highlighted) : lines.map(escapeHtml);
  return rendered
    .map(
      (line, index) =>
        `<div class="file-viewer__line"><span class="file-viewer__num" aria-hidden="true">${index + 1}</span><span class="file-viewer__text">${line || " "}</span></div>`,
    )
    .join("");
}
