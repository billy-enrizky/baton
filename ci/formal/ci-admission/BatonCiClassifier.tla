---------------------------- MODULE BatonCiClassifier ----------------------------
EXTENDS Naturals, FiniteSets, TLC

\* The classifier is a decision table: an event and a changed-path class map to
\* the workflow outputs that select the gates. Mutations flip one cell and each
\* must violate its invariant. The windows output models the Windows
\* cross-check condition `event != 'pull_request' || build_needed == 'true'`,
\* which follows the build output.
CONSTANTS ExtensionSkipsExtension,
          ExtensionRunsRust,
          ExtensionKeepsWindows,
          DocsRunsGate,
          UnknownSkipsRust,
          NonPrSkipsGate

Events == {"pull_request", "push", "merge_group", "workflow_dispatch", "unknown"}
Classes == {"empty", "docs", "extension", "code", "meta", "unknown"}
Gates == {"check", "build", "test", "debt", "extension", "windows"}
Outputs == Gates \cup {"docs_only"}

VARIABLES event, pathClass, outputs

vars == <<event, pathClass, outputs>>

\* Workflow gate selection before any mutation. The Extension job condition is
\* docs_only == 'false', so the extension gate is selected whenever docs_only
\* is false. A docs-only pull request selects no gate at all; an extension-only
\* pull request selects only the Extension job; every other pull request and
\* every non-PR event selects every gate.
BaseOutputs(e, c) ==
  IF e # "pull_request"
    THEN [o \in Outputs |-> o # "docs_only"]
  ELSE IF c = "docs"
    THEN [o \in Outputs |-> o = "docs_only"]
  ELSE IF c = "extension"
    THEN [o \in Outputs |-> o = "extension"]
  ELSE [o \in Outputs |-> o # "docs_only"]

ComputedOutputs(e, c) ==
  LET base == BaseOutputs(e, c)
      isPr == e = "pull_request"
  IN [o \in Outputs |->
        CASE o = "extension" ->
               IF ExtensionSkipsExtension /\ isPr /\ c = "extension" THEN FALSE ELSE base[o]
          [] o = "docs_only" ->
               IF ExtensionSkipsExtension /\ isPr /\ c = "extension" THEN TRUE ELSE base[o]
          [] o \in {"check", "build", "test"} ->
               IF ExtensionRunsRust /\ isPr /\ c = "extension" THEN TRUE
               ELSE IF DocsRunsGate /\ isPr /\ c = "docs" /\ o = "check" THEN TRUE
               ELSE IF UnknownSkipsRust /\ isPr /\ c = "unknown" /\ o = "build" THEN FALSE
               ELSE IF NonPrSkipsGate /\ ~isPr /\ o = "test" THEN FALSE
               ELSE base[o]
          [] o = "windows" ->
               IF ExtensionRunsRust /\ isPr /\ c = "extension" THEN TRUE
               ELSE IF ExtensionKeepsWindows /\ isPr /\ c = "extension" THEN TRUE
               ELSE base[o]
          [] o = "debt" -> base[o]
     ]

Init ==
  /\ event \in Events
  /\ pathClass \in Classes
  /\ outputs = ComputedOutputs(event, pathClass)

Next ==
  \E e \in Events, c \in Classes:
    /\ event' = e
    /\ pathClass' = c
    /\ outputs' = ComputedOutputs(e, c)

Spec == Init /\ [][Next]_vars

TypeOK ==
  /\ event \in Events
  /\ pathClass \in Classes
  /\ outputs \in [Outputs -> BOOLEAN]

ExtensionOnlySkipsRust ==
  event = "pull_request" /\ pathClass = "extension" =>
    /\ ~outputs["check"] /\ ~outputs["build"] /\ ~outputs["test"] /\ ~outputs["debt"]
    /\ ~outputs["windows"] /\ outputs["extension"] /\ ~outputs["docs_only"]

DocsOnlyRunsNothing ==
  event = "pull_request" /\ pathClass = "docs" =>
    /\ ~outputs["check"] /\ ~outputs["build"] /\ ~outputs["test"] /\ ~outputs["debt"]
    /\ ~outputs["windows"] /\ ~outputs["extension"] /\ outputs["docs_only"]

StrongerClassesRunRust ==
  event = "pull_request" /\ pathClass \in {"empty", "code", "meta", "unknown"} =>
    /\ outputs["check"] /\ outputs["build"] /\ outputs["test"] /\ outputs["debt"]
    /\ outputs["windows"] /\ outputs["extension"] /\ ~outputs["docs_only"]

NonPrRunsEveryGate ==
  event # "pull_request" =>
    /\ outputs["check"] /\ outputs["build"] /\ outputs["test"] /\ outputs["debt"]
    /\ outputs["windows"] /\ outputs["extension"] /\ ~outputs["docs_only"]

ExtensionRunsUnlessDocs ==
  outputs["extension"] <=> ~outputs["docs_only"]

WindowsFollowsBuild ==
  outputs["windows"] <=> outputs["build"]

===============================================================================