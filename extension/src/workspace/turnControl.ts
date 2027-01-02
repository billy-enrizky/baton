/// One explicit lifecycle for the composer's turn controls: Steer and
/// Interrupt on a running turn, Retry turn on a failed turn, and the
/// permission mode switch. Every control is keyed by its thread and action:
/// at most one request is in flight for a key, only the newest request id
/// settles it, a failure keeps the exact payload Try again replays (same
/// text, turn, mode, and idempotency key, so a request that actually landed
/// is replayed instead of sent twice), and switching threads clears pending
/// and failures while keeping `seq` monotonic so a late reply cannot paint
/// the next thread.

import type { PermissionMode } from "./permissions";
import type { ReplyClaim } from "./replyQuote";

export type TurnControlAction = "steer" | "interrupt" | "retry" | "permission";

export type TurnControlReply = ReplyClaim;

export type TurnControlPayload =
  | {
      kind: "steer";
      threadId: string;
      text: string;
      idempotencyKey: string;
      reply: TurnControlReply | null;
    }
  | { kind: "interrupt"; threadId: string; idempotencyKey: string }
  | { kind: "retry"; threadId: string; turn: number; idempotencyKey: string }
  | { kind: "permission"; threadId: string; mode: PermissionMode };

/// Action names contain no colon, so the key cannot collide with another
/// action on another thread.
export function turnControlKey(
  threadId: string,
  action: TurnControlAction,
): string {
  return `${action}:${threadId}`;
}

export type TurnControlRequest = {
  requestId: number;
  key: string;
  action: TurnControlAction;
  payload: TurnControlPayload;
};

export type TurnControlFailure = {
  key: string;
  action: TurnControlAction;
  message: string;
  payload: TurnControlPayload;
};

export type TurnControlState = {
  /// Monotonic id across every key, reset, and retry.
  seq: number;
  pending: Record<string, TurnControlRequest>;
  failures: Record<string, TurnControlFailure>;
};

export const INITIAL_TURN_CONTROL: TurnControlState = {
  seq: 0,
  pending: {},
  failures: {},
};

export type TurnControlBegin = {
  started: boolean;
  requestId: number | null;
  state: TurnControlState;
};

/// Starts one control. A repeat click on the key that is already working is
/// dropped; another control on the same thread (or the same control on
/// another thread) starts independently without clearing the first key's
/// spinner or failure.
export function beginTurnControl(
  state: TurnControlState,
  payload: TurnControlPayload,
): TurnControlBegin {
  const key = turnControlKey(payload.threadId, payload.kind);
  if (state.pending[key]) {
    return { started: false, requestId: null, state };
  }
  const requestId = state.seq + 1;
  const failures = { ...state.failures };
  delete failures[key];
  return {
    started: true,
    requestId,
    state: {
      seq: requestId,
      pending: {
        ...state.pending,
        [key]: { requestId, key, action: payload.kind, payload },
      },
      failures,
    },
  };
}

/// True only while `requestId` is still the newest request for its key.
export function isTurnControlCurrent(
  state: TurnControlState,
  threadId: string,
  action: TurnControlAction,
  requestId: number,
): boolean {
  return (
    state.pending[turnControlKey(threadId, action)]?.requestId === requestId
  );
}

/// The newest reply for this key landed, so its spinner clears.
export function turnControlDone(
  state: TurnControlState,
  threadId: string,
  action: TurnControlAction,
  requestId: number,
): TurnControlState {
  const key = turnControlKey(threadId, action);
  if (state.pending[key]?.requestId !== requestId) return state;
  const pending = { ...state.pending };
  delete pending[key];
  const failures = { ...state.failures };
  delete failures[key];
  return { ...state, pending, failures };
}

/// The newest failure for this key landed, so its spinner clears and the
/// plain error shows beside that control only. The failure keeps the pending
/// request's payload, not the current draft, so Try again replays exactly
/// what failed.
export function turnControlFailed(
  state: TurnControlState,
  threadId: string,
  action: TurnControlAction,
  requestId: number,
  message: string,
): TurnControlState {
  const key = turnControlKey(threadId, action);
  const request = state.pending[key];
  if (!request || request.requestId !== requestId) return state;
  const pending = { ...state.pending };
  delete pending[key];
  return {
    seq: state.seq,
    pending,
    failures: {
      ...state.failures,
      [key]: {
        key,
        action,
        message,
        payload: request.payload,
      },
    },
  };
}

export type TurnControlRetry = {
  requestId: number;
  payload: TurnControlPayload;
  state: TurnControlState;
} | null;

/// Starts one new request that replays the failed control's exact payload.
export function retryTurnControl(
  state: TurnControlState,
  threadId: string,
  action: TurnControlAction,
): TurnControlRetry {
  const failure = state.failures[turnControlKey(threadId, action)];
  if (!failure) return null;
  const began = beginTurnControl(state, failure.payload);
  if (!began.started || began.requestId === null) return null;
  return {
    requestId: began.requestId,
    payload: failure.payload,
    state: began.state,
  };
}

export type TurnControlView = {
  /// This control has a request in flight.
  busy: boolean;
  /// The action in flight for this control.
  action: TurnControlAction | null;
  /// Plain failure for this control only, else null.
  error: string | null;
  /// The payload Try again replays for this control.
  retryPayload: TurnControlPayload | null;
};

const IDLE_VIEW: TurnControlView = {
  busy: false,
  action: null,
  error: null,
  retryPayload: null,
};

export function turnControlView(
  state: TurnControlState,
  threadId: string,
  action: TurnControlAction,
): TurnControlView {
  if (!threadId) return IDLE_VIEW;
  const key = turnControlKey(threadId, action);
  const request = state.pending[key];
  const failure = state.failures[key];
  return {
    busy: request !== undefined,
    action: request?.action ?? null,
    error: failure?.message ?? null,
    retryPayload: failure?.payload ?? null,
  };
}

/// Thread switch: drops every pending request and failure but keeps `seq`
/// monotonic so a reply for the previous thread can never settle a new one.
export function resetTurnControl(state: TurnControlState): TurnControlState {
  if (
    Object.keys(state.pending).length === 0 &&
    Object.keys(state.failures).length === 0
  ) {
    return state;
  }
  return { seq: state.seq, pending: {}, failures: {} };
}
