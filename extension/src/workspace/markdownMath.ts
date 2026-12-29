/// Math delimiters inside Markdown prose. The scanner runs before Marked so a
/// formula that contains a table pipe stays one cell, and skips code, HTML
/// tags, and link labels. Rendering is synchronous only to the extent of
/// swapping in readable source; KaTeX loads lazily in mathTypeset.ts.

export const MARKDOWN_MATH_MAX_EXPRESSIONS = 64;
export const MARKDOWN_MATH_MAX_SOURCE_CHARS = 4000;

export type MarkdownMathExpression = {
  tex: string;
  display: boolean;
};

export type PreparedMarkdownMath = {
  text: string;
  tokens: string[];
  expressions: MarkdownMathExpression[];
};

const FENCE_OPEN = /^ {0,3}(`{3,}|~{3,})[ \t]*(.*)$/;
const FENCE_CLOSE = /^ {0,3}(`{3,}|~{3,})[ \t]*$/;
const BLOCKQUOTE_LINE = /^( {0,3}(?:> ?)+)(.*)$/;
const REFERENCE_DEFINITION = /^(?: {0,3}> ?)* {0,3}\[([^\]]+)\]:/;
const CODE_ELEMENTS = new Set(["code", "pre", "kbd", "samp", "textarea"]);
const LINK_SCAN_BUDGET = 250_000;
const DELIMITER_SCAN_BUDGET = 250_000;

type ScanBudget = { remaining: number };
type ScanBudgets = { link: ScanBudget; delimiter: ScanBudget };

export function mayContainMath(text: string): boolean {
  if (text.includes("\\(") || text.includes("\\[")) return true;
  if (text.includes("$")) return true;
  return /(?:(?<!`)`{3,}|(?<!~)~{3,})[ \t]*math\b/.test(text);
}

type AddMath = (tex: string, display: boolean) => string | null;

function countBlockquoteMarkers(prefix: string): number {
  let count = 0;
  for (const character of prefix) {
    if (character === ">") count += 1;
  }
  return count;
}

function quoteContentStart(line: string, depth: number): number {
  let index = 0;
  let seen = 0;
  while (seen < depth && index < line.length) {
    if (line[index] === ">") {
      seen += 1;
      index += 1;
      if (line[index] === " ") index += 1;
      continue;
    }
    index += 1;
  }
  return index;
}

export function prepareMarkdownMath(text: string): PreparedMarkdownMath {
  if (!mayContainMath(text)) return { text, tokens: [], expressions: [] };
  const expressions: MarkdownMathExpression[] = [];
  const tokens: string[] = [];
  const decoded = decodeNumericCharacterReferences(text);
  let prefix = "\uE000BATONMATH";
  while (text.includes(prefix) || decoded.includes(prefix)) prefix += "X";
  const add: AddMath = (tex, display) => {
    const normalized = tex.trim();
    if (
      !normalized ||
      normalized.length > MARKDOWN_MATH_MAX_SOURCE_CHARS ||
      expressions.length >= MARKDOWN_MATH_MAX_EXPRESSIONS
    ) {
      return null;
    }
    const index = expressions.length;
    expressions.push({ tex: normalized, display });
    const token = `${prefix}${index}\uE001`;
    tokens.push(token);
    return token;
  };
  const references = collectReferenceLabels(text);
  const budgets: ScanBudgets = {
    link: { remaining: LINK_SCAN_BUDGET },
    delimiter: { remaining: DELIMITER_SCAN_BUDGET },
  };

  return { text: transformMathText(text, add, references, budgets), tokens, expressions };
}

function decodeNumericCharacterReferences(text: string): string {
  return text.replace(
    /&#(?:[xX]([0-9a-fA-F]+)|(\d+));?/g,
    (match, hex: string | undefined, decimal: string | undefined) => {
      const code = hex !== undefined ? Number.parseInt(hex, 16) : Number.parseInt(decimal ?? "", 10);
      if (!Number.isFinite(code) || code <= 0 || code > 0x10ffff) return match;
      return String.fromCodePoint(code);
    },
  );
}

function normalizeReferenceLabel(label: string): string {
  return label.replace(/\s+/g, " ").trim().toLowerCase();
}

function collectReferenceLabels(text: string): Set<string> {
  const labels = new Set<string>();
  for (const line of text.split("\n")) {
    const match = REFERENCE_DEFINITION.exec(line);
    if (!match) continue;
    const label = normalizeReferenceLabel(match[1] ?? "");
    if (label) labels.add(label);
  }
  return labels;
}

function transformMathText(
  text: string,
  add: AddMath,
  references: ReadonlySet<string>,
  budgets: ScanBudgets,
): string {
  const lines = text.split("\n");
  const out: string[] = [];
  let prose: string[] = [];
  const flush = () => {
    if (prose.length === 0) return;
    out.push(scanInlineMath(prose.join("\n"), add, references, budgets));
    prose = [];
  };

  for (let i = 0; i < lines.length; ) {
    const line = lines[i] ?? "";
    const quote = BLOCKQUOTE_LINE.exec(line);
    if (quote) {
      flush();
      const quotePrefix = quote[1] ?? ">";
      const depth = countBlockquoteMarkers(quotePrefix);
      const inner = [quote[2] ?? ""];
      let next = i + 1;
      while (next < lines.length) {
        const candidate = lines[next] ?? "";
        const nested = BLOCKQUOTE_LINE.exec(candidate);
        if (!nested || countBlockquoteMarkers(nested[1] ?? "") < depth) break;
        inner.push(candidate.slice(quoteContentStart(candidate, depth)));
        next += 1;
      }
      const transformed = transformMathText(inner.join("\n"), add, references, budgets).split("\n");
      for (const innerLine of transformed) {
        out.push(innerLine ? `${quotePrefix}${innerLine}` : quotePrefix.trimEnd());
      }
      i = next;
      continue;
    }

    const open = FENCE_OPEN.exec(line);
    if (!open) {
      prose.push(line);
      i += 1;
      continue;
    }
    const fence = open[1] ?? "```";
    const marker = fence[0] ?? "`";
    const language = (open[2] ?? "").trim().split(/\s+/)[0]?.toLowerCase() ?? "";
    let closing = i + 1;
    let closed = false;
    while (closing < lines.length) {
      const close = FENCE_CLOSE.exec(lines[closing] ?? "");
      if (close?.[1] && close[1][0] === marker && close[1].length >= fence.length) {
        closed = true;
        break;
      }
      closing += 1;
    }
    if (!closed) {
      flush();
      for (let index = i; index < lines.length; index += 1) out.push(lines[index] ?? "");
      i = lines.length;
      break;
    }
    if (language === "math") {
      const tex = lines.slice(i + 1, closing).join("\n");
      const token = add(tex, true);
      if (token) {
        flush();
        out.push(token);
        i = closing + 1;
        continue;
      }
    }
    flush();
    for (let index = i; index <= closing; index += 1) out.push(lines[index] ?? "");
    i = closing + 1;
  }
  flush();
  return out.join("\n");
}

export function restoreMarkdownMath(
  html: string,
  tokens: string[],
  expressions: MarkdownMathExpression[],
): string {
  if (tokens.length === 0) return html;
  const replacements = new Map<string, { html: string; text: string }>();
  for (let index = 0; index < tokens.length; index += 1) {
    const token = tokens[index];
    const expression = expressions[index];
    if (!token || !expression) continue;
    replacements.set(token, {
      html: mathPlaceholderHtml(expression, index),
      text: escapeHtml(expression.tex),
    });
  }
  if (replacements.size === 0) return html;

  let output = "";
  let index = 0;
  let codeDepth = 0;
  while (index < html.length) {
    const tagStart = html.indexOf("<", index);
    const textEnd = tagStart < 0 ? html.length : tagStart;
    if (textEnd > index) {
      const text = html.slice(index, textEnd);
      output += codeDepth > 0 ? text : replaceMathTokens(text, replacements, "html");
      index = textEnd;
      continue;
    }
    const tagEnd = findTagEnd(html, index);
    if (tagEnd < 0) {
      output += html.slice(index);
      break;
    }
    const tag = html.slice(index, tagEnd + 1);
    output += replaceMathTokens(tag, replacements, "text");
    const name = /^<(\/?)\s*([a-zA-Z][a-zA-Z0-9-]*)/.exec(tag);
    if (name) {
      const tagName = (name[2] ?? "").toLowerCase();
      if (CODE_ELEMENTS.has(tagName)) {
        if (name[1] === "/") codeDepth = Math.max(0, codeDepth - 1);
        else if (!tag.endsWith("/>")) codeDepth += 1;
      }
    }
    index = tagEnd + 1;
  }
  return output;
}

function findTagEnd(html: string, start: number): number {
  let quote: string | null = null;
  for (let index = start + 1; index < html.length; index += 1) {
    const character = html[index];
    if (quote) {
      if (character === quote) quote = null;
    } else if (character === '"' || character === "'") {
      quote = character;
    } else if (character === ">") {
      return index;
    }
  }
  return -1;
}

function replaceMathTokens(
  segment: string,
  replacements: ReadonlyMap<string, { html: string; text: string }>,
  style: "html" | "text",
): string {
  let result = segment;
  for (const [token, replacement] of replacements) {
    if (!result.includes(token)) continue;
    result = result.split(token).join(style === "html" ? replacement.html : replacement.text);
  }
  return result;
}

function mathPlaceholderHtml(expression: MarkdownMathExpression, index: number): string {
  const source = escapeHtml(expression.tex);
  const display = expression.display;
  const attributes = [
    `class="md-math${display ? " md-math--display" : ""}"`,
    `data-baton-math="${index}"`,
    `data-math-source="${source}"`,
    ...(display
      ? [
          'data-math-display="true"',
          'role="group"',
          'tabindex="0"',
          'aria-label="Scroll display equation"',
        ]
      : []),
  ].join(" ");
  return `<span ${attributes}>${source}</span>`;
}

function escapeHtml(text: string): string {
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

function scanInlineMath(
  text: string,
  add: AddMath,
  references: ReadonlySet<string>,
  budgets: ScanBudgets,
): string {
  const out: string[] = [];
  let index = 0;
  while (index < text.length) {
    const character = text[index] ?? "";
    if (character === "`") {
      const run = runLength(text, index, "`");
      const close = findBacktickClose(text, index + run, run, budgets.delimiter);
      const end = close >= 0 ? close + run : index + run;
      out.push(text.slice(index, end));
      index = end;
      continue;
    }
    if (character === "<" && /[A-Za-z!/]/.test(text[index + 1] ?? "")) {
      const close = text.indexOf(">", index + 1);
      if (close >= 0) {
        out.push(text.slice(index, close + 1));
        index = close + 1;
        continue;
      }
    }
    if (character === "!" && text[index + 1] === "[") {
      const end = skipLink(text, index + 1, budgets.link);
      if (end > 0) {
        out.push(text.slice(index, end));
        index = end;
        continue;
      }
      const reference = skipReferenceLabel(text, index + 1, references, budgets.link);
      if (reference > 0) {
        out.push(text.slice(index, reference));
        index = reference;
        continue;
      }
    }
    if (character === "[") {
      const end = skipLink(text, index, budgets.link);
      if (end > 0) {
        out.push(text.slice(index, end));
        index = end;
        continue;
      }
      const reference = skipReferenceLabel(text, index, references, budgets.link);
      if (reference > 0) {
        out.push(text.slice(index, reference));
        index = reference;
        continue;
      }
    }
    if (character === "\\") {
      const next = text[index + 1];
      if (next === "(" || next === "[") {
        const display = next === "[";
        const close = findBackslashCloser(text, index + 2, display ? "]" : ")", !display, budgets.delimiter);
        if (close >= 0) {
          const tex = text.slice(index + 2, close);
          if (tex.trim() && !(display && isCitationBracketMath(tex))) {
            const token = add(tex, display);
            if (token) {
              out.push(token);
              index = close + 2;
              continue;
            }
          }
        }
      }
      out.push(text.slice(index, index + 2));
      index += 2;
      continue;
    }
    if (character === "$") {
      const run = runLength(text, index, "$");
      if (run >= 2) {
        const close = findDollarRun(text, index + run, run, false, false, budgets.delimiter);
        if (close >= 0) {
          const tex = text.slice(index + run, close);
          if (tex.trim()) {
            const token = add(tex, true);
            if (token) {
              out.push(token);
              index = close + run;
              continue;
            }
          }
        }
        out.push(text.slice(index, index + run));
        index += run;
        continue;
      }
      const previous = text[index - 1];
      const next = text[index + 1];
      if (rejectsSingleDollarOpen(previous, next)) {
        out.push(character);
        index += 1;
        continue;
      }
      const close = findDollarRun(text, index + 1, 1, true, true, budgets.delimiter);
      if (close >= 0) {
        const tex = text.slice(index + 1, close);
        const closePrevious = text[close - 1];
        const closeNext = text[close + 1];
        if (
          tex.trim() &&
          !rejectsSingleDollarClose(closePrevious, closeNext) &&
          !isDollarAmount(tex)
        ) {
          const token = add(tex, false);
          if (token) {
            out.push(token);
            index = close + 1;
            continue;
          }
        }
      }
      out.push(character);
      index += 1;
      continue;
    }
    out.push(character);
    index += 1;
  }
  return out.join("");
}

function runLength(text: string, start: number, character: string): number {
  let length = 0;
  while (text[start + length] === character) length += 1;
  return length;
}

function findBacktickClose(
  text: string,
  from: number,
  size: number,
  budget: ScanBudget,
): number {
  for (let index = from; index < text.length; index += 1) {
    if (!spendBudget(budget)) return -1;
    if (text[index] !== "`") continue;
    const run = runLength(text, index, "`");
    if (run === size) return index;
    index += run - 1;
  }
  return -1;
}

function spendBudget(budget: ScanBudget): boolean {
  budget.remaining -= 1;
  return budget.remaining > 0;
}

function findDollarRun(
  text: string,
  from: number,
  size: number,
  singleLine: boolean,
  stopAtBacktick: boolean,
  budget: ScanBudget,
): number {
  for (let index = from; index < text.length; index += 1) {
    if (!spendBudget(budget)) return -1;
    const character = text[index] ?? "";
    if (singleLine && (character === "\n" || character === "\r")) return -1;
    if (stopAtBacktick && character === "`") return -1;
    if (character === "\\") {
      index += 1;
      continue;
    }
    if (character !== "$") continue;
    const run = runLength(text, index, "$");
    if (run === size) return index;
    index += run - 1;
  }
  return -1;
}

function findBackslashCloser(
  text: string,
  from: number,
  close: string,
  singleLine: boolean,
  budget: ScanBudget,
): number {
  for (let index = from; index < text.length; index += 1) {
    if (!spendBudget(budget)) return -1;
    const character = text[index] ?? "";
    if (singleLine && (character === "\n" || character === "\r")) return -1;
    if (character === "`") return -1;
    if (character !== "\\") continue;
    if (text[index + 1] === close) return index;
    index += 1;
  }
  return -1;
}

function skipLink(text: string, labelStart: number, budget: ScanBudget): number {
  const labelEnd = findMatchingBracket(text, labelStart, budget);
  if (labelEnd < 0) return -1;
  const tail = text[labelEnd + 1];
  if (tail === "(") {
    const close = findMatchingParen(text, labelEnd + 1, budget);
    return close >= 0 ? close + 1 : labelEnd + 1;
  }
  if (tail === "[") {
    const close = findMatchingBracket(text, labelEnd + 1, budget);
    return close >= 0 ? close + 1 : labelEnd + 1;
  }
  return -1;
}

function skipReferenceLabel(
  text: string,
  labelStart: number,
  references: ReadonlySet<string>,
  budget: ScanBudget,
): number {
  if (references.size === 0) return -1;
  const labelEnd = findMatchingBracket(text, labelStart, budget);
  if (labelEnd < 0) return -1;
  const label = normalizeReferenceLabel(text.slice(labelStart + 1, labelEnd));
  return label && references.has(label) ? labelEnd + 1 : -1;
}

function findMatchingBracket(text: string, start: number, budget: ScanBudget): number {
  let depth = 0;
  for (let index = start; index < text.length; index += 1) {
    if (!spendBudget(budget)) return -1;
    const character = text[index] ?? "";
    if (character === "\\") {
      index += 1;
      continue;
    }
    if (character === "`") {
      const run = runLength(text, index, "`");
      const close = findBacktickClose(text, index + run, run, budget);
      if (close >= 0) {
        index = close + run - 1;
        continue;
      }
    }
    if (character === "\n" && text[index + 1] === "\n") return -1;
    if (character === "[") depth += 1;
    else if (character === "]") {
      depth -= 1;
      if (depth === 0) return index;
    }
  }
  return -1;
}

function findMatchingParen(text: string, start: number, budget: ScanBudget): number {
  let depth = 0;
  for (let index = start; index < text.length; index += 1) {
    if (!spendBudget(budget)) return -1;
    const character = text[index] ?? "";
    if (character === "\\") {
      index += 1;
      continue;
    }
    if (character === "\n" && text[index + 1] === "\n") return -1;
    if (character === "(") depth += 1;
    else if (character === ")") {
      depth -= 1;
      if (depth === 0) return index;
    }
  }
  return -1;
}

function isMathDelimiterSpace(character: string | undefined): boolean {
  return character === undefined || /^[ \t\r\n]$/.test(character);
}

const CJK_TEXT = /[\u2010-\u2027\u2E80-\uD7FF\uF900-\uFFEF]/;

function isDigitCode(code: number): boolean {
  return code >= 48 && code <= 57;
}

function isAsciiLetterCode(code: number): boolean {
  return (code | 32) >= 97 && (code | 32) <= 122;
}

function isAsciiLetter(character: string | undefined): boolean {
  return character !== undefined && isAsciiLetterCode(character.charCodeAt(0));
}

function isCitationBracketMath(tex: string): boolean {
  return /^[\d\s,]+$/.test(tex);
}

function rejectsSingleDollarOpen(
  previous: string | undefined,
  next: string | undefined,
): boolean {
  if (isMathDelimiterSpace(next) || next === ",") return true;
  return (
    previous !== undefined &&
    isDigitCode(previous.charCodeAt(0)) &&
    next !== undefined &&
    (CJK_TEXT.test(next) || (/\p{P}/u.test(next) && !"([{_\\".includes(next)))
  );
}

function rejectsSingleDollarClose(
  previous: string | undefined,
  next: string | undefined,
): boolean {
  if (isMathDelimiterSpace(previous)) return true;
  if (next !== undefined && isDigitCode(next.charCodeAt(0))) return true;
  if (
    previous === "," &&
    next !== undefined &&
    !isMathDelimiterSpace(next) &&
    !/[.,;:)\]}]/.test(next)
  ) {
    return true;
  }
  return (
    previous !== undefined &&
    ("./(".includes(previous) || CJK_TEXT.test(previous)) &&
    (isAsciiLetter(next) || next === "_" || next === "{")
  );
}

function dollarAmountWordScanner(): (character: string) => boolean {
  let lead: "start" | "number" | "amount" | "notAmount" = "start";
  let braces = 0;
  let command: "none" | "escape" | "name" = "none";
  let letters = 0;
  return (character) => {
    const code = character.charCodeAt(0);
    if (lead !== "amount") {
      if (lead === "start") {
        lead = isDigitCode(code) ? "number" : "notAmount";
      } else if (lead === "number" && !isDigitCode(code) && character !== "." && character !== ",") {
        lead = isMathDelimiterSpace(character) || "!):;?".includes(character) ? "amount" : "notAmount";
      }
      return false;
    }
    if (command === "escape") {
      command = isAsciiLetterCode(code) ? "name" : "none";
      return false;
    }
    if (command === "name") {
      if (isAsciiLetterCode(code)) return false;
      command = "none";
    }
    if (character === "\\") {
      command = "escape";
    } else if (character === "{") {
      braces += 1;
    } else if (character === "}" && braces > 0) {
      braces -= 1;
    } else if (
      braces === 0 &&
      (isAsciiLetterCode(code) || (code > 127 && /\p{L}/u.test(character)))
    ) {
      letters += 1;
      return letters >= 3;
    }
    letters = 0;
    return false;
  };
}

function isFinishedExpression(tex: string): boolean {
  if (!/[\p{L}\p{M}\p{N}\p{Pe}!%|°…∞.]$/u.test(tex) || tex.replace(/\\[\s\S]/g, "").includes("%")) {
    return false;
  }
  let depth = 0;
  for (const [bracket] of tex.matchAll(/[\p{Ps}\p{Pe}]/gu)) {
    depth += /\p{Ps}/u.test(bracket) ? 1 : -1;
    if (depth < 0) return false;
  }
  return depth === 0;
}

function isDollarAmount(tex: string): boolean {
  if (!/^[0-9][0-9.,]*[ \t\r\n!):;?]/.test(tex)) return false;
  const scanner = dollarAmountWordScanner();
  for (const character of tex) {
    if (scanner(character)) return true;
  }
  return !/\\[a-zA-Z]|[\^_]/.test(tex) && !isFinishedExpression(tex);
}
