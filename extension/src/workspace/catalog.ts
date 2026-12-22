export type Harness = {
  id: string;
  name: string;
  kind: "builtin" | "configured";
  binary: string;
  model: string | null;
  auth: {
    mode: string;
    description: string;
    api_key_present: boolean;
    api_recipe_ready: boolean;
    vendor_login: boolean;
    api_key: boolean;
    custom_base_url: boolean;
  };
  effort: {
    supported: boolean;
    kind: string;
    values: string[];
  };
};

export type ModelCatalog = {
  provider: string;
  current: string;
  models: string[];
};

export type EffortCatalog = {
  provider: string;
  effort: {
    supported: boolean;
    kind: string;
    values: string[];
  };
};

let nextId = 1;

export async function request<T>(
  command: string,
  args: Record<string, unknown> = {},
): Promise<T> {
  const id = nextId++;
  const reply = await chrome.runtime.sendMessage({
    type: "baton-request",
    request: { v: 1, kind: "request", id, command, args },
  });
  if (!reply?.ok) throw new Error(reply?.error ?? "bridge error");
  if (!reply.response?.ok) {
    throw new Error(reply.response?.error?.message ?? "host error");
  }
  return reply.response.result as T;
}
