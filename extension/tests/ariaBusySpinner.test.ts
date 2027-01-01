import { describe, expect, test } from "bun:test";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import { parseAst } from "rolldown/parseAst";

type AstNode = { type: string; start: number; [key: string]: unknown };

const SOURCE_ROOT = join(import.meta.dirname, "..", "src");
const SPINNER_COMPONENTS = new Set(["Spinner", "BusyLabel", "LoadingLine"]);

type BusySite = { file: string; line: number; element: string; hasSpinner: boolean };

function isNode(value: unknown): value is AstNode {
  return (
    typeof value === "object" &&
    value !== null &&
    "type" in value &&
    typeof (value as { type: unknown }).type === "string" &&
    "start" in value
  );
}

function childNodes(node: AstNode): AstNode[] {
  const children: AstNode[] = [];
  for (const value of Object.values(node)) {
    if (Array.isArray(value)) {
      for (const item of value) if (isNode(item)) children.push(item);
    } else if (isNode(value)) {
      children.push(value);
    }
  }
  return children;
}

function jsxName(node: AstNode): string | null {
  if (node.type === "JSXIdentifier") return String(node.name ?? "");
  if (node.type === "JSXMemberExpression") {
    const object = jsxName(node.object as AstNode);
    const property = jsxName(node.property as AstNode);
    return object && property ? `${object}.${property}` : null;
  }
  if (node.type === "JSXNamespacedName") {
    const namespace = jsxName(node.namespace as AstNode);
    const name = jsxName(node.name as AstNode);
    return namespace && name ? `${namespace}:${name}` : null;
  }
  if (node.type === "JSXText" || node.type === "StringLiteral") return null;
  return null;
}

function subtreeShowsSpinner(node: AstNode): boolean {
  if (node.type === "JSXOpeningElement" || node.type === "JSXSelfClosingElement") {
    const tag = jsxName(node.name as AstNode);
    if (tag && SPINNER_COMPONENTS.has(tag)) return true;
    const attributes = Array.isArray(node.attributes) ? node.attributes : [];
    for (const attribute of attributes) {
      if (
        isNode(attribute) &&
        attribute.type === "JSXAttribute" &&
        jsxName(attribute.name as AstNode) === "data-spinner"
      ) {
        return true;
      }
    }
  }
  return childNodes(node).some(subtreeShowsSpinner);
}

// Quotes the element slice for one source string; a busy site counts as covered
// when a spinner component, data-spinner, or the spinner text sits inside the
// element that owns the attribute, never in a sibling.
function busySites(source: string, file: string): BusySite[] {
  const program = parseAst(source, { lang: "tsx", sourceType: "module" }) as unknown as AstNode;
  const sites: BusySite[] = [];

  const walk = (node: AstNode, ancestors: AstNode[]): void => {
    if (node.type === "JSXAttribute" && jsxName(node.name as AstNode) === "aria-busy") {
      for (let index = ancestors.length - 1; index >= 0; index--) {
        const owner = ancestors[index];
        if (!owner) continue;
        if (owner.type !== "JSXOpeningElement" && owner.type !== "JSXSelfClosingElement") continue;
        let scope: AstNode = owner;
        if (owner.type === "JSXOpeningElement") {
          const parent = ancestors[index - 1];
          if (parent && parent.type === "JSXElement") scope = parent;
        }
        sites.push({
          file,
          line: source.slice(0, node.start).split("\n").length,
          element: jsxName(owner.name as AstNode) ?? "?",
          hasSpinner: subtreeShowsSpinner(scope),
        });
        break;
      }
    }
    for (const child of childNodes(node)) walk(child, [...ancestors, node]);
  };
  walk(program, []);
  return sites;
}

function workspaceFiles(dir: string): string[] {
  const files: string[] = [];
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) files.push(...workspaceFiles(path));
    else if (path.endsWith(".tsx")) files.push(path);
  }
  return files;
}

describe("aria-busy spinner guard", () => {
  test("flags a busy control whose loading state has no spinner", () => {
    const sites = busySites(
      `export const a = <button aria-busy={busy} disabled={busy}>{busy ? "Saving" : "Save"}</button>;`,
      "fixture.tsx",
    );
    expect(sites).toHaveLength(1);
    expect(sites[0]?.hasSpinner).toBe(false);
    expect(sites[0]?.line).toBe(1);
  });

  test("accepts a spinner nested inside the busy element", () => {
    const sites = busySites(
      `export const b = <div aria-busy={busy}><div className="row"><span>{busy ? <Spinner /> : null}</span></div></div>;`,
      "fixture.tsx",
    );
    expect(sites).toHaveLength(1);
    expect(sites[0]?.hasSpinner).toBe(true);
    expect(sites[0]?.element).toBe("div");
  });

  test("does not accept a spinner that sits in a sibling element", () => {
    const sites = busySites(
      `export const c = <div>{busy ? <Spinner /> : null}<button aria-busy={busy}>Save</button></div>;`,
      "fixture.tsx",
    );
    expect(sites).toHaveLength(1);
    expect(sites[0]?.hasSpinner).toBe(false);
    expect(sites[0]?.element).toBe("button");
  });

  test("counts BusyLabel, LoadingLine, and data-spinner as loading marks", () => {
    const sites = busySites(
      `export const d = <><button aria-busy={busy}><BusyLabel>Saving...</BusyLabel></button><p aria-busy="true"><LoadingLine>Loading...</LoadingLine></p><span aria-busy={busy} data-spinner="" /></>;`,
      "fixture.tsx",
    );
    expect(sites).toHaveLength(3);
    expect(sites.every((site) => site.hasSpinner)).toBe(true);
  });

  test("plain spinner text is not a loading mark", () => {
    const sites = busySites(
      `export const e = <button aria-busy={busy}>spinner</button>;`,
      "fixture.tsx",
    );
    expect(sites).toHaveLength(1);
    expect(sites[0]?.hasSpinner).toBe(false);
  });

  test("every aria-busy control in the workspace source renders a spinner", () => {
    const sites = workspaceFiles(SOURCE_ROOT).flatMap((path) =>
      busySites(readFileSync(path, "utf8"), relative(SOURCE_ROOT, path)),
    );
    expect(sites.length).toBeGreaterThanOrEqual(100);
    const missing = sites
      .filter((site) => !site.hasSpinner)
      .map((site) => `${site.file}:${site.line} <${site.element}>`);
    expect(missing).toEqual([]);
  });
});
