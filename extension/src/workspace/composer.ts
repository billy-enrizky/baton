export type ComposerCatalog = {
  models: string[];
  current: string;
  efforts: string[];
};

export type ComposerSelection = {
  models: string[];
  model: string;
  efforts: string[];
  effort: string;
};

export function pickComposerValue(
  values: string[],
  candidate: string | null | undefined,
) {
  const value = (candidate ?? "").trim();
  if (value && values.includes(value)) return value;
  return values[0] ?? value;
}

/// Resolves the model and effort lists after a harness, thread, or catalog
/// change. The configured current model stays selectable even when the host
/// catalog does not list it, and a remembered or thread-stored choice wins
/// when it is still offered.
export function resolveComposerSelection(
  catalog: ComposerCatalog,
  preferred: { model?: string | null; effort?: string | null } = {},
): ComposerSelection {
  const current = (catalog.current ?? "").trim();
  const models =
    current && !catalog.models.includes(current)
      ? [current, ...catalog.models]
      : [...catalog.models];
  const remembered = (preferred.model ?? "").trim();
  const model = models.includes(remembered)
    ? remembered
    : models.includes(current)
      ? current
      : (models[0] ?? remembered);
  return {
    models,
    model,
    efforts: [...catalog.efforts],
    effort: pickComposerValue(catalog.efforts, preferred.effort),
  };
}

export function filterModelOptions(models: string[], query: string) {
  const needle = query.trim().toLowerCase();
  if (!needle) return models;
  return models.filter((model) => model.toLowerCase().includes(needle));
}

export function composerTriggerLabel(input: {
  harness: string;
  model: string;
  effort: string;
}) {
  return {
    harness: input.harness || "Harness",
    model: input.model || "Default model",
    effort:
      input.effort && input.effort !== "default" ? input.effort : "",
  };
}
