/// One explicit lifecycle for the composer's Send: expanding tab mentions,
/// checking the handoff preview, waiting for the handoff decision, and
/// delivering the prompt (creating a thread when needed, then submit or
/// queue-add). Only one run exists at a time; every await checks the run's
/// monotonic request id, so a reply or error that lands after a thread switch
/// never moves the next thread, clears its prompt, starts its turn poll, or
/// paints its error. A delivery keeps its exact request (thread, text,
/// handoff flag, idempotency key) so Try again replays that request instead
/// of sending the prompt twice. A run that is still delivering when the user
/// leaves the thread parks its draft here: a late failure puts the draft back
/// in its own thread and a late success drops it, so the message is never
/// lost and the thread on screen never changes.

import { isNewThreadDraftKey } from "./drafts";
import type { ReplyClaim } from "./replyQuote";

export type ComposerSendPhase =
  | "idle"
  | "preparing"
  | "checking"
  | "awaiting"
  | "delivering"
  | "failed";

/// The reply target a delivery quoted; its claim lets a successful replay
/// clear that target only while no newer send has claimed the same strip.
export type ComposerSendReply = ReplyClaim;

export type ComposerHandoff = {
  payload: string;
  unseen: number;
  prompt: string;
  reply: ComposerSendReply | null;
};

/// The exact host write a run sent. A failure keeps it so Try again replays
/// the same payload and idempotency key. `reply` is the reply target the
/// prompt quoted, kept so a successful replay clears exactly that target.
/// `sourceKey` is the draft slot the send came from (a thread id, or the New
/// thread draft row that created the thread), kept because a created thread
/// takes the draft owner id over and the source row can no longer be read
/// from the draft key alone.
export type ComposerSendDelivery = {
  command: "submit" | "queue-add";
  threadId: string;
  text: string;
  skipHandoff: boolean;
  idempotencyKey: string;
  reply: ComposerSendReply | null;
  sourceKey: string;
};

/// A delivering run that a thread switch took off screen. Its host write is
/// still in flight, so its settled reply either puts the draft back in its
/// own thread (failure) or forgets it (success).
export type ComposerSendDetached = {
  requestId: number;
  draftKey: string;
  draft: string;
};

export type ComposerSendState = {
  phase: ComposerSendPhase;
  /// Monotonic id for the newest run; every await checks it.
  requestId: number;
  /// The thread the run's failed draft belongs to, or "new" while the run
  /// still has to create one.
  draftKey: string;
  /// The composer text the run started with; a failed run puts it back in
  /// the draft so the message survives leaving the thread.
  draft: string;
  /// The handoff preview waiting for a decision, only while awaiting.
  handoff: ComposerHandoff | null;
  /// The delivery request the run sent; kept on failure for Try again.
  delivery: ComposerSendDelivery | null;
  /// Raw error of the failed run, only while failed.
  error: string | null;
  /// Delivering runs that left the screen, oldest first; a late failure or
  /// success removes only its own entry.
  detached: ComposerSendDetached[];
};

export const INITIAL_COMPOSER_SEND: ComposerSendState = {
  phase: "idle",
  requestId: 0,
  draftKey: "",
  draft: "",
  handoff: null,
  delivery: null,
  error: null,
  detached: [],
};

export type ComposerSendBegin = {
  started: boolean;
  requestId: number | null;
  state: ComposerSendState;
};

/// Starts one run from idle or a failed run. A Send while another run is
/// preparing, checking, delivering, or while the handoff preview waits for a
/// decision is dropped, and a new run clears the previous failure. A new run
/// on a thread supersedes that thread's parked draft, so a late failure of an
/// older run cannot bring its text back while the newer send runs.
export function beginComposerSend(
  state: ComposerSendState,
  draftKey: string,
  draft: string,
): ComposerSendBegin {
  if (state.phase !== "idle" && state.phase !== "failed") {
    return { started: false, requestId: null, state };
  }
  const requestId = state.requestId + 1;
  return {
    started: true,
    requestId,
    state: {
      phase: "preparing",
      requestId,
      draftKey,
      draft,
      handoff: null,
      delivery: null,
      error: null,
      // A new run on the same thread supersedes that thread's parked draft. A
      // New thread run (the "new" slot or an unsent draft row) has not
      // created its thread yet, so it leaves other New thread runs' parked
      // drafts alone: that text belongs to its own future thread.
      detached: isNewThreadDraftKey(draftKey)
        ? state.detached
        : state.detached.filter((entry) => entry.draftKey !== draftKey),
    },
  };
}

/// The run created its thread, so a failed draft now belongs to that thread.
export function composerSendThread(
  state: ComposerSendState,
  requestId: number,
  threadId: string,
): ComposerSendState {
  if (state.phase === "delivering" && state.requestId === requestId) {
    if (state.draftKey === threadId) return state;
    return { ...state, draftKey: threadId };
  }
  // The run created its thread while the user was on another thread: the
  // parked draft belongs to that created thread now, so a late failure puts
  // the text back there and not under "new".
  if (
    !state.detached.some(
      (entry) => entry.requestId === requestId && entry.draftKey !== threadId,
    )
  ) {
    return state;
  }
  return {
    ...state,
    detached: state.detached.map((entry) =>
      entry.requestId === requestId ? { ...entry, draftKey: threadId } : entry,
    ),
  };
}

/// The draft a run owns: the on-screen run's draft, or the parked draft of a
/// run that left the screen while delivering.
export function composerSendDraftOf(
  state: ComposerSendState,
  requestId: number,
): { draftKey: string; draft: string } | null {
  if (state.requestId === requestId && state.draftKey !== "") {
    return { draftKey: state.draftKey, draft: state.draft };
  }
  const parked = state.detached.find((entry) => entry.requestId === requestId);
  return parked ? { draftKey: parked.draftKey, draft: parked.draft } : null;
}

/// True while `requestId` is the run on screen, before it settles or fails.
export function isComposerSendCurrent(
  state: ComposerSendState,
  requestId: number,
): boolean {
  return (
    (state.phase === "preparing" ||
      state.phase === "checking" ||
      state.phase === "delivering") &&
    state.requestId === requestId
  );
}

/// Tab mentions are expanded; the run now asks the host whether the thread
/// needs a handoff preview.
export function composerSendChecking(
  state: ComposerSendState,
  requestId: number,
): ComposerSendState {
  if (state.phase !== "preparing" || state.requestId !== requestId) return state;
  return { ...state, phase: "checking" };
}

/// The handoff preview is up and waits for Send with handoff, Send without
/// handoff, or Cancel.
export function composerSendAwaiting(
  state: ComposerSendState,
  requestId: number,
  handoff: ComposerHandoff,
): ComposerSendState {
  if (state.phase !== "checking" || state.requestId !== requestId) return state;
  return { ...state, phase: "awaiting", handoff };
}

/// Confirming the handoff preview starts its delivery under a new request id,
/// so a late preview reply can never match the run that sends.
export function composerSendConfirmHandoff(
  state: ComposerSendState,
  draft: string,
): ComposerSendBegin {
  if (state.phase !== "awaiting" || state.handoff === null) {
    return { started: false, requestId: null, state };
  }
  const requestId = state.requestId + 1;
  return {
    started: true,
    requestId,
    state: {
      phase: "delivering",
      requestId,
      draftKey: state.draftKey,
      draft,
      handoff: null,
      delivery: null,
      error: null,
      detached: state.detached,
    },
  };
}

/// The run moves from preparing (no handoff check needed) or checking (the
/// preview said no handoff is needed) into its host write.
export function composerSendDelivering(
  state: ComposerSendState,
  requestId: number,
): ComposerSendState {
  if (
    (state.phase !== "preparing" && state.phase !== "checking") ||
    state.requestId !== requestId
  ) {
    return state;
  }
  return { ...state, phase: "delivering" };
}

/// Records the exact delivery request the run is about to send. A failure
/// keeps it so Try again replays the same payload and idempotency key.
export function composerSendDelivery(
  state: ComposerSendState,
  requestId: number,
  delivery: ComposerSendDelivery,
): ComposerSendState {
  if (state.phase !== "delivering" || state.requestId !== requestId) return state;
  if (state.delivery === delivery) return state;
  return { ...state, delivery };
}

/// Removes the parked draft of `requestId`, if any. A late success of a run
/// that left the screen forgets its draft because the host took the prompt.
function dropDetached(
  state: ComposerSendState,
  requestId: number,
): ComposerSendState {
  if (!state.detached.some((entry) => entry.requestId === requestId)) return state;
  return {
    ...state,
    detached: state.detached.filter((entry) => entry.requestId !== requestId),
  };
}

/// The newest run finished, so the composer is idle again. The request id is
/// kept so a late reply for the settled run never matches the next one; a
/// late success of a parked run only forgets its parked draft.
export function composerSendDone(
  state: ComposerSendState,
  requestId: number,
): ComposerSendState {
  if (state.phase !== "delivering" || state.requestId !== requestId) {
    return dropDetached(state, requestId);
  }
  return {
    phase: "idle",
    requestId: state.requestId,
    draftKey: "",
    draft: "",
    handoff: null,
    delivery: null,
    error: null,
    detached: state.detached,
  };
}

export type ComposerSendFailure = {
  state: ComposerSendState;
  /// The draft to put back in its thread: the failed run's own draft while it
  /// is on screen, or a parked run's draft when its late failure lands.
  draft: { draftKey: string; draft: string } | null;
  /// True when the inline failure is now on screen for the current run.
  painted: boolean;
};

/// The newest run failed: the composer shows the plain error inline with Try
/// again, keeps the delivery request for an exact replay, and lets an edit to
/// the prompt clear it. A late failure of a parked run paints nothing and
/// hands back its parked draft so it returns to its own thread.
export function composerSendFailed(
  state: ComposerSendState,
  requestId: number,
  message: string,
): ComposerSendFailure {
  if (isComposerSendCurrent(state, requestId)) {
    return {
      state: {
        phase: "failed",
        requestId: state.requestId,
        draftKey: state.draftKey,
        draft: state.draft,
        handoff: null,
        delivery: state.delivery,
        error: message,
        detached: state.detached,
      },
      draft: { draftKey: state.draftKey, draft: state.draft },
      painted: true,
    };
  }
  const parked = state.detached.find((entry) => entry.requestId === requestId);
  if (parked === undefined) {
    return { state, draft: null, painted: false };
  }
  return {
    state: dropDetached(state, requestId),
    draft: { draftKey: parked.draftKey, draft: parked.draft },
    painted: false,
  };
}

/// Editing the prompt clears the failed run so Send starts fresh; a run that
/// is still in flight is untouched.
export function clearComposerSendFailure(
  state: ComposerSendState,
): ComposerSendState {
  if (state.phase !== "failed") return state;
  return {
    phase: "idle",
    requestId: state.requestId,
    draftKey: "",
    draft: "",
    handoff: null,
    delivery: null,
    error: null,
    detached: state.detached,
  };
}

/// Cancel from the handoff preview closes it and returns to idle.
export function cancelComposerHandoff(
  state: ComposerSendState,
): ComposerSendState {
  if (state.phase !== "awaiting") return state;
  return {
    phase: "idle",
    requestId: state.requestId,
    draftKey: "",
    draft: "",
    handoff: null,
    delivery: null,
    error: null,
    detached: state.detached,
  };
}

/// Editing or replacing the prompt clears a failed run, and closes a handoff
/// preview that was built for the previous text so the next Send checks the
/// new text. A run that is still in flight is untouched.
export function editComposerSendPrompt(
  state: ComposerSendState,
): ComposerSendState {
  if (state.phase === "failed") return clearComposerSendFailure(state);
  if (state.phase === "awaiting") return cancelComposerHandoff(state);
  return state;
}

export type ComposerSendRetry =
  | {
      kind: "delivery";
      requestId: number;
      delivery: ComposerSendDelivery;
      state: ComposerSendState;
    }
  | { kind: "send"; draft: string; state: ComposerSendState };

/// Starts one retry of the failed run. A failed delivery replays the exact
/// recorded request under a new id; a failure before the host write returns
/// the draft so the send starts from the composer again.
export function retryComposerSend(
  state: ComposerSendState,
): ComposerSendRetry | null {
  if (state.phase !== "failed") return null;
  if (state.delivery === null) {
    return { kind: "send", draft: state.draft, state };
  }
  const requestId = state.requestId + 1;
  return {
    kind: "delivery",
    requestId,
    delivery: state.delivery,
    state: {
      ...state,
      phase: "delivering",
      requestId,
      error: null,
    },
  };
}

/// Thread switch or leaving the thread: invalidates the run in flight by
/// moving the id so a late reply paints nothing on the next thread, and
/// clears any handoff preview, failed draft, or failure. A run that was
/// already delivering parks its draft so its settled reply can still put the
/// text back in its own thread (failure) or forget it (success).
export function resetComposerSend(state: ComposerSendState): ComposerSendState {
  if (state.phase === "idle") return state;
  const detached =
    state.phase === "delivering"
      ? [
          ...state.detached.filter((entry) => entry.requestId !== state.requestId),
          {
            requestId: state.requestId,
            draftKey: state.draftKey,
            draft: state.draft,
          },
        ]
      : state.detached;
  return {
    phase: "idle",
    requestId: state.requestId + 1,
    draftKey: "",
    draft: "",
    handoff: null,
    delivery: null,
    error: null,
    detached,
  };
}

export type ComposerSendView = {
  /// One run owns the composer: Send is dropped while preparing, checking,
  /// delivering, or while the handoff preview waits for a decision.
  busy: boolean;
  /// The Send button shows its Starting... spinner.
  sending: boolean;
  /// The Send button shows its Checking handoff... spinner.
  handoffBusy: boolean;
  /// The handoff preview waits for a decision, so Send stays disabled.
  handoffPending: boolean;
  handoff: ComposerHandoff | null;
  /// Plain failure of the newest run, else null.
  error: string | null;
};

export function composerSendView(state: ComposerSendState): ComposerSendView {
  return {
    busy: state.phase !== "idle" && state.phase !== "failed",
    sending: state.phase === "preparing" || state.phase === "delivering",
    handoffBusy: state.phase === "checking",
    handoffPending: state.phase === "awaiting",
    handoff: state.phase === "awaiting" ? state.handoff : null,
    error: state.phase === "failed" ? state.error : null,
  };
}
