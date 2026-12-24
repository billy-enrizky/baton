export type PermissionMode =
  | "plan"
  | "default"
  | "acceptEdits"
  | "bypassPermissions";

export type PermissionOption = {
  mode: PermissionMode;
  label: string;
  description: string;
  privilege: number;
};

export type ResolvedPermissionOption = PermissionOption & {
  disabledReason?: string;
};

/// Baton's permission modes in the T3 Code vocabulary: the same four steps,
/// from read-only to unchecked. `bypassPermissions` is never grantable.
const supervised: ResolvedPermissionOption = {
  mode: "default",
  label: "Supervised",
  description: "Ask before commands and file changes.",
  privilege: 1,
};

export const permissionOptions: PermissionOption[] = [
  {
    mode: "plan",
    label: "Plan",
    description: "Read-only: the agent can look but cannot change files or run commands.",
    privilege: 0,
  },
  supervised,
  {
    mode: "acceptEdits",
    label: "Auto-accept edits",
    description: "Auto-approve edits, ask before other actions.",
    privilege: 2,
  },
  {
    mode: "bypassPermissions",
    label: "Full access",
    description: "Allow commands and edits without prompts.",
    privilege: 3,
  },
];

export function permissionOption(mode: string | null | undefined): PermissionOption {
  return permissionOptions.find((option) => option.mode === mode) ?? supervised;
}

export function permissionLabel(mode: string | null | undefined): string {
  return permissionOption(mode).label;
}

/// Modes at or below the host grant ceiling stay selectable; anything above
/// it is listed with the reason so the control never claims a capability the
/// grant does not carry.
export function permissionOptionsForCeiling(
  ceiling: string | null | undefined,
): ResolvedPermissionOption[] {
  const limit = permissionOption(ceiling ?? "default");
  return permissionOptions.map((option) =>
    option.privilege > limit.privilege
      ? {
          ...option,
          disabledReason: `Above the host grant ceiling (${limit.label}).`,
        }
      : option,
  );
}

export function permissionHint(
  options: ResolvedPermissionOption[],
  mode: string,
): string {
  const option = options.find((entry) => entry.mode === mode) ?? supervised;
  return option.disabledReason ?? option.description;
}
