import bash from "highlight.js/lib/languages/bash";
import c from "highlight.js/lib/languages/c";
import cpp from "highlight.js/lib/languages/cpp";
import csharp from "highlight.js/lib/languages/csharp";
import css from "highlight.js/lib/languages/css";
import diff from "highlight.js/lib/languages/diff";
import dockerfile from "highlight.js/lib/languages/dockerfile";
import go from "highlight.js/lib/languages/go";
import ini from "highlight.js/lib/languages/ini";
import java from "highlight.js/lib/languages/java";
import javascript from "highlight.js/lib/languages/javascript";
import json from "highlight.js/lib/languages/json";
import kotlin from "highlight.js/lib/languages/kotlin";
import lua from "highlight.js/lib/languages/lua";
import makefile from "highlight.js/lib/languages/makefile";
import markdownLanguage from "highlight.js/lib/languages/markdown";
import php from "highlight.js/lib/languages/php";
import python from "highlight.js/lib/languages/python";
import ruby from "highlight.js/lib/languages/ruby";
import rust from "highlight.js/lib/languages/rust";
import shell from "highlight.js/lib/languages/shell";
import sql from "highlight.js/lib/languages/sql";
import swift from "highlight.js/lib/languages/swift";
import typescript from "highlight.js/lib/languages/typescript";
import xml from "highlight.js/lib/languages/xml";
import yaml from "highlight.js/lib/languages/yaml";
import hljs from "highlight.js/lib/core";
import { Lexer, Marked, type RendererObject, type Tokens } from "marked";
import { prepareMarkdownMath, restoreMarkdownMath } from "./markdownMath";

const languages = {
  bash,
  c,
  cpp,
  css,
  csharp,
  diff,
  dockerfile,
  go,
  ini,
  java,
  javascript,
  json,
  kotlin,
  lua,
  makefile,
  markdown: markdownLanguage,
  php,
  python,
  ruby,
  rust,
  shell,
  sql,
  swift,
  typescript,
  xml,
  yaml,
} as const;

for (const [name, language] of Object.entries(languages)) {
  hljs.registerLanguage(name, language);
}
hljs.registerLanguage("sh", bash);
hljs.registerLanguage("toml", ini);
hljs.registerLanguage("js", javascript);
hljs.registerLanguage("py", python);
hljs.registerLanguage("rs", rust);
hljs.registerLanguage("ts", typescript);
hljs.registerLanguage("yml", yaml);

function escapeHtml(text: string) {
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

function unescapeHtml(text: string) {
  return text
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/&amp;/g, "&");
}

function stripTags(html: string) {
  return html.replace(/<[^>]*>/g, "");
}

const CALLOUT_TITLES: Record<string, string> = {
  note: "Note",
  tip: "Tip",
  important: "Important",
  warning: "Warning",
  caution: "Caution",
};

const CALLOUT_MARKER = /^\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\][ \t]*(?:\n|$)?/i;

const renderer: RendererObject = {
  link({ href, title, tokens }) {
    const text = this.parser.parseInline(tokens);
    const titleAttribute = title ? ` title="${escapeHtml(title)}"` : "";
    return `<a href="${escapeHtml(href)}"${titleAttribute} target="_blank" rel="noreferrer">${text}</a>`;
  },
  code({ text, lang, escaped }) {
    const language = lang?.trim().split(/\s+/)[0]?.toLowerCase();
    const source = escaped ? unescapeHtml(text) : text;
    if (language && hljs.getLanguage(language)) {
      const highlighted = hljs.highlight(source, { language, ignoreIllegals: true }).value;
      return `<pre><code class="hljs language-${escapeHtml(language)}">${highlighted}</code></pre>\n`;
    }
    return `<pre><code>${escapeHtml(source)}</code></pre>\n`;
  },
  list(token: Tokens.List) {
    const body = token.items.map((item) => this.listitem(item)).join("");
    if (!token.ordered) return `<ul>\n${body}</ul>\n`;
    const start = typeof token.start === "number" ? token.start : 1;
    const last = start + Math.max(0, token.items.length - 1);
    const digits = Math.max(String(start).length, String(last).length);
    const gutter =
      digits > 1 ? ` data-list-gutter="${Math.min(digits, 5)}"` : "";
    const startAttribute = start !== 1 ? ` start="${start}"` : "";
    return `<ol${startAttribute}${gutter}>\n${body}</ol>\n`;
  },
  listitem(token: Tokens.ListItem) {
    const body = this.parser.parse(token.tokens);
    return `<li${token.task ? ' class="md-task-item"' : ""}>${body}</li>\n`;
  },
  checkbox(token: Tokens.Checkbox) {
    const checked = token.checked === true;
    return `<span class="md-task" role="checkbox" tabindex="0" aria-checked="${checked}" data-md-task></span> `;
  },
  blockquote(token: Tokens.Blockquote) {
    const first = token.tokens[0];
    if (first?.type === "paragraph") {
      const match = CALLOUT_MARKER.exec(first.text);
      if (match) {
        const kind = (match[1] ?? "note").toLowerCase();
        const remainder = first.text.slice(match[0].length);
        const inline = remainder
          ? this.parser.parseInline(Lexer.lexInline(remainder, { gfm: true, breaks: true }))
          : "";
        const rest = token.tokens.length > 1 ? this.parser.parse(token.tokens.slice(1)) : "";
        const title = CALLOUT_TITLES[kind] ?? "Note";
        return `<blockquote class="md-callout md-callout--${kind}" data-callout="${kind}"><p class="md-callout__title">${title}</p>${
          inline ? `<p class="md-callout__body">${inline}</p>` : ""
        }${rest}</blockquote>\n`;
      }
    }
    return `<blockquote>\n${this.parser.parse(token.tokens)}\n</blockquote>\n`;
  },
  table(token) {
    const header = token.header
      .map((cell) => this.tablecell({ ...cell, header: true }))
      .join("");
    const body = token.rows
      .map((row) => {
        const cells = row
          .map((cell, index) => {
            const html = this.tablecell({ ...cell, header: false });
            const label = escapeHtml(
              stripTags(this.parser.parseInline(token.header[index]?.tokens ?? [])),
            );
            return html.replace(/^<td/, `<td data-label="${label}"`);
          })
          .join("");
        return `<tr>${cells}</tr>`;
      })
      .join("");
    return `<div class="table-wrap"><table><thead><tr>${header}</tr></thead><tbody>${body}</tbody></table></div>\n`;
  },
};

const markdown = new Marked({ gfm: true, breaks: true, renderer });

export function renderMarkdown(text: string, sanitize: (html: string) => string): string {
  const prepared = prepareMarkdownMath(text);
  const html = sanitize(markdown.parse(prepared.text, { async: false }));
  return restoreMarkdownMath(html, prepared.tokens, prepared.expressions);
}

export function highlightCode(text: string, language: string | null): string | null {
  if (!language || !hljs.getLanguage(language)) return null;
  return hljs.highlight(text, { language, ignoreIllegals: true }).value;
}
