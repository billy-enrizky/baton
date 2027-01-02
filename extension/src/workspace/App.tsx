import {
  lazy,
  Suspense,
  useEffect,
  useLayoutEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
  type CSSProperties,
  type DragEvent,
  type KeyboardEvent,
  type PointerEvent,
  type ReactNode,
} from "react";
import { createPortal } from "react-dom";

type WorkspaceSection =
  | "threads"
  | "activity"
  | "changes"
  | "files"
  | "skills"
  | "automations"
  | "tasks"
  | "usage"
  | "settings"
  | "openbrowser"
  | "browser";

const TerminalPane = lazy(() =>
  import("./TerminalPane").then((module) => ({ default: module.TerminalPane })),
);
import {
  ActivityLogIcon,
  ArchiveIcon,
  ArrowDownIcon,
  ArrowLeftIcon,
  ArrowRightIcon,
  ArrowTopRightIcon,
  ArrowUpIcon,
  BarChartIcon,
  ChatBubbleIcon,
  CheckboxIcon,
  ChevronDownIcon,
  ChevronLeftIcon,
  ChevronRightIcon,
  ClockIcon,
  CodeIcon,
  ColumnsIcon,
  Cross2Icon,
  CubeIcon,
  DotsHorizontalIcon,
  DoubleArrowDownIcon,
  DoubleArrowUpIcon,
  DownloadIcon,
  ExclamationTriangleIcon,
  ExternalLinkIcon,
  EyeNoneIcon,
  FileIcon,
  FileTextIcon,
  FrameIcon,
  GearIcon,
  GlobeIcon,
  HamburgerMenuIcon,
  IdCardIcon,
  ImageIcon,
  InputIcon,
  KeyboardIcon,
  LayersIcon,
  LightningBoltIcon,
  LockClosedIcon,
  MagnifyingGlassIcon,
  PauseIcon,
  PersonIcon,
  PlayIcon,
  PlusIcon,
  ReaderIcon,
  ReloadIcon,
  ResetIcon,
  RocketIcon,
  SewingPinIcon,
  StopIcon,
  TableIcon,
  TargetIcon,
  TrashIcon,
} from "@radix-ui/react-icons";
import { Command } from "cmdk";
import {
  PALETTE_COMMANDS,
  paletteGroups,
  shortcutLabel,
  type PaletteCommandId,
  type PaletteCommandSpec,
} from "./paletteModel";
import { MessageBody } from "./MessageBody";
import { FileViewer } from "./FileViewer";
import { buildFileTree, directoryPaths, filterFilePaths } from "./fileTree";
import {
  INITIAL_FILES_PANEL,
  beginFilesGrep,
  beginFilesList,
  beginFilesSearch,
  clearFilesFailure,
  clearFilesSearch,
  filesGrepDone,
  filesGrepFailed,
  filesListDone,
  filesListFailed,
  filesPanelView,
  filesScopeKey,
  filesSearchDone,
  filesSearchFailed,
  isFilesRequestCurrent,
  resetFilesPanel,
  type FilesChannel,
  type FilesPanelState,
  type FilesRequest,
} from "./filesPanel";
import { fileIconKind } from "./fileView";
import {
  INITIAL_FILE_CREATE,
  INITIAL_FILE_EDITOR,
  beginFileCreate,
  beginFileEdit,
  beginFileSave,
  cancelFileDelete,
  cancelFileEdit,
  closeFileCreate,
  closeFileEditor,
  confirmFileDelete,
  fileCreateDone,
  fileCreateFailed,
  fileCreateView,
  fileDeleteDone,
  fileDeleteFailed,
  fileEditorView,
  fileSaveDone,
  fileSaveFailed,
  isFileCreateCurrent,
  isFileDeleteCurrent,
  isFileSaveCurrent,
  openFileCreate,
  openFileEditor,
  promptFileDelete,
  resetFileCreate,
  updateFileCreatePath,
  updateFileDraft,
  type FileCreateRequest,
  type FileCreateState,
  type FileDeleteRequest,
  type FileEditorOpen,
  type FileEditorState,
  type FileSaveRequest,
} from "./fileEdit";
import { ReasoningRow } from "./ReasoningRow";
import { ToolGroupRow } from "./ToolGroupRow";
import { groupToolMessages } from "./toolGroupModel";
import { ComposerPicker } from "./ComposerPicker";
import {
  INITIAL_VOICE_INPUT,
  beginVoice,
  cancelVoice,
  microphoneErrorText,
  retryVoice,
  voiceBusy,
  voiceElapsedText,
  voiceErrorHint,
  voiceInsertion,
  voiceRecordingStarted,
  voiceRecordingStopped,
  voiceRequestFailed,
  voiceTranscriptionDone,
  voiceTranscriptionFailed,
  type VoiceInputState,
} from "./voiceInput";
import { startVoiceCapture, type VoiceCapture } from "./voiceRecorder";
import { DiffView } from "./DiffView";
import { PermissionChip } from "./PermissionChip";
import { BranchChip } from "./BranchChip";
import { branchSwitchNotice, type BranchRow } from "./branchModel";
import { ThreadRowMenu } from "./ThreadRowMenu";
import { ThreadDeleteDialog } from "./ThreadDeleteDialog";
import { NewThreadDialog } from "./NewThreadDialog";
import { projectSettingsRoot } from "./newThreadModel";
import {
  awaitThreadIdle,
  errorText,
  isThreadGoneError,
  neighborThreadAfterDelete,
} from "./threadDeleteModel";
import {
  INITIAL_THREAD_DELETE,
  beginThreadDelete,
  cancelThreadDelete,
  isThreadDeleteCurrent,
  openThreadDelete as openThreadDeleteState,
  threadDeleteDone,
  threadDeleteFailed,
  threadDeleteGone,
  threadDeleteStoppingDone,
  threadDeleteView,
  type ThreadDeleteState,
} from "./threadDeleteAction";
import {
  INITIAL_FOLLOW,
  followScrollBehavior,
  followSummary,
  reduceFollow,
  scrollEndTop,
  showScrollToEnd,
  type FollowEvent,
  type FollowState,
  type ScrollMetrics,
} from "./transcriptFollow";
import { anyInteractionVisible, firstNeedsYou, type NeedsYouAsk } from "./needsYou";
import {
  anchorDelta,
  anchorStaleForScroll,
  firstVisibleAnchor,
  type ScrollAnchor,
} from "./scrollAnchor";
import { GoalActionError, GoalBanner } from "./GoalBanner";
import { GoalChip } from "./GoalChip";
import {
  goalBannerModel,
  goalStateFromThread,
  goalStatusFromThread,
  mergeThreadConfigResponse,
  type GoalAction,
} from "./goalModel";
import { harnessAuthNotice, type HarnessAuthNotice } from "./auth";
import { BrandLogo } from "./BrandLogo";
import { ProviderSetup, ProviderSetupSkeleton } from "./ProviderSetup";
import { harnessReady, pickInitialHarness, readyHarness } from "./providerSetupModel";
import { HelperSetup } from "./HelperSetup";
import { SidebarSkeleton } from "./SidebarSkeleton";
import {
  INITIAL_LIST_LOAD,
  beginListLoad,
  clearListLoadError,
  isListLoadCurrent,
  listLoadFail,
  listLoadOk,
  listLoadView,
  resetListLoad,
  type ListLoadState,
} from "./listLoad";
import {
  INITIAL_THREAD_ARCHIVE,
  beginThreadArchive,
  isThreadArchiveCurrent,
  threadArchiveDone,
  threadArchiveFailed,
  threadArchiveRow,
  type ThreadArchiveState,
} from "./threadArchive";
import {
  INITIAL_GOAL_ACTION,
  beginGoalAction,
  goalActionDone,
  goalActionFailed,
  goalActionRow,
  isGoalActionCurrent,
  type GoalActionState,
} from "./goalAction";
import {
  INITIAL_TURN_CONTROL,
  beginTurnControl,
  isTurnControlCurrent,
  resetTurnControl,
  retryTurnControl,
  turnControlDone,
  turnControlFailed,
  turnControlView,
  type TurnControlAction,
  type TurnControlPayload,
  type TurnControlState,
} from "./turnControl";
import {
  INITIAL_SCHEDULE_ACTION,
  SCHEDULE_PAGE_KEY,
  beginScheduleAction,
  isScheduleActionCurrent,
  scheduleActionDone,
  scheduleActionFailed,
  scheduleActionRow,
  type ScheduleAction,
  type ScheduleActionState,
} from "./scheduleAction";
import {
  INITIAL_PROFILE_ACTION,
  beginProfileAction,
  isProfileActionCurrent,
  profileActionDone,
  profileActionFailed,
  profileActionRow,
  type ProfileActionState,
} from "./profileAction";
import {
  INITIAL_TASK_START,
  beginTaskStart,
  isTaskStartCurrent,
  taskStartDone,
  taskStartFailed,
  taskStartRow,
  type TaskStartState,
} from "./taskStart";
import {
  INITIAL_TASKS_REFRESH,
  beginTasksRefresh,
  isTasksRefreshCurrent,
  tasksRefreshDone,
  tasksRefreshFailed,
  tasksRefreshView,
  type TasksRefreshState,
} from "./tasksRefresh";
import {
  INITIAL_LOCAL_IMPORT_SCAN,
  clearLocalImportScanFailure,
  isLocalImportScanCurrent,
  localImportScanDone,
  localImportScanFailed,
  localImportScanView,
  mergeLocalImportReport,
  requestLocalImportScan,
  type LocalImportScanState,
} from "./localImportRefresh";
import {
  INITIAL_ATTACHMENT_STAGE,
  attachmentStageDone,
  attachmentStageFailed,
  attachmentStageScope,
  attachmentStageView,
  beginAttachmentStage,
  isAttachmentStageCurrent,
  resetAttachmentStage,
  type AttachmentStageState,
} from "./attachmentStage";
import {
  INITIAL_BRANCH_SWITCH,
  beginBranchSwitch,
  branchSwitchDone,
  branchSwitchFailed,
  branchSwitchPayload,
  branchSwitchView,
  clearBranchSwitchFailure,
  isBranchSwitchCurrent,
  resetBranchSwitch,
  type BranchSwitchPayload,
  type BranchSwitchState,
} from "./branchSwitch";
import {
  INITIAL_MENTION_SEARCH,
  beginMentionSearch,
  mentionFilesArgs,
  mentionFilesDone,
  mentionFilesFailed,
  mentionSearchScope,
  mentionSearchSession,
  mentionSearchView,
  mentionTabsDone,
  mentionTabsFailed,
  resetMentionSearch,
  retryMentionFiles,
  retryMentionTabs,
  updateMentionQuery,
  type MentionSearchSession,
  type MentionSearchState,
} from "./mentionSearch";
import {
  INITIAL_INTERACTION_ANSWER,
  INITIAL_INTERACTION_ROSTER,
  approvalAnswerPayload,
  beginInteractionAnswer,
  beginInteractionRoster,
  clearInteractionAnswerFailure,
  editQuestionCustom,
  finishInteractionRoster,
  interactionAnswerAfterRoster,
  interactionAnswerArgs,
  interactionAnswerCommand,
  interactionAnswerDone,
  interactionAnswerFailed,
  interactionAnswerKey,
  interactionAnswerKeyFor,
  interactionAnswerView,
  interactionSectionBusy,
  isInteractionAnswerCurrent,
  isInteractionRosterCurrent,
  pickQuestionOption,
  pruneInteractionAnswers,
  questionAnswerPayload,
  questionDraftReady,
  questionDraftSelectionCount,
  resetInteractionAnswers,
  resetInteractionRoster,
  type InteractionAnswerPayload,
  type InteractionAnswerState,
  type InteractionRosterOutcome,
  type InteractionRosterRequest,
  type InteractionRosterState,
  type QuestionDraft,
} from "./interactionAnswer";
import {
  INITIAL_GIT_SETTINGS,
  beginFormSave,
  beginGitLoad,
  beginGitSave,
  editFormSave,
  editGitSettings,
  formSaveDone,
  formSaveFailed,
  formSaveView,
  gitLoadDone,
  gitLoadFailed,
  gitLoadUnavailable,
  gitSaveDone,
  gitSaveFailed,
  gitSettingsView,
  initialFormSave,
  isFormSaveCurrent,
  isGitNotRepositoryError,
  isGitRequestCurrent,
  resetFormSave,
  resetGitSettings,
  retryFormSave,
  retryGitLoad,
  retryGitSave,
  type FormSaveState,
  type GitSettingsState,
  type GitSettingsValues,
} from "./settingsSave";
import {
  INITIAL_QUEUE_ACTION,
  QUEUE_PAGE_KEY,
  beginQueueAction,
  isQueueActionCurrent,
  queueActionDone,
  queueActionFailed,
  queueActionRow,
  queueEntryKey,
  type QueueAction,
  type QueueActionState,
} from "./queueAction";
import {
  INITIAL_MCP_ACTION,
  beginMcpAction,
  clearMcpActionNotice,
  closeMcpAction,
  mcpActionDone,
  mcpActionFailed,
  mcpActionView,
  openMcpAction,
  type McpActionKind,
  type McpActionNotice,
  type McpActionState,
} from "./mcpAction";
import {
  INITIAL_REVIEW_ACTION,
  REVIEW_COMPOSER_KEY,
  REVIEW_PAGE_KEY,
  beginReviewAction,
  isReviewActionCurrent,
  reviewActionDone,
  reviewActionFailed,
  reviewActionRow,
  reviewNoteKey,
  type ReviewActionKind,
  type ReviewActionState,
} from "./reviewNotes";
import {
  INITIAL_GIT_ACTION,
  beginGitAction,
  clearGitActionTransportErrors,
  closeGitAction,
  editGitAction,
  gitActionDone,
  gitActionFailed,
  gitActionNoticeText,
  gitActionRetryPayload,
  gitActionView,
  isGitActionCurrent,
  openGitAction,
  type GitActionKind,
  type GitActionNotice,
  type GitActionPayload,
  type GitActionState,
} from "./gitAction";
import {
  INITIAL_CHECKPOINT_DIFF,
  beginCheckpointDiff,
  checkpointDiffDone,
  checkpointDiffFailed,
  checkpointDiffRow,
  clearCheckpointDiffTransportErrors,
  isCheckpointDiffCurrent,
  resetCheckpointDiff,
  type CheckpointDiffState,
} from "./checkpointDiff";
import {
  INITIAL_QUICK_COMMAND,
  beginQuickCommand,
  isQuickCommandCurrent,
  quickCommandDone,
  quickCommandFailed,
  quickCommandRow,
  type QuickCommandState,
} from "./quickCommand";
import {
  INITIAL_SKILL_PUBLISH,
  beginSkillPublish,
  closeSkillPublish,
  isSkillPublishCurrent,
  openSkillPublish,
  setSkillPublishReplace,
  setSkillPublishTarget,
  skillPublishDone,
  skillPublishFailed,
  skillPublishKey,
  skillPublishRow,
  type SkillPublishPayload,
  type SkillPublishState,
} from "./skillPublish";
import { BusyLabel, LoadingLine, Spinner } from "./Spinner";
import { RemoteAccessPanel } from "./RemoteAccessPanel";
import {
  INITIAL_REMOTE_ACCESS,
  beginRemoteAction,
  beginRemoteLoad,
  isRemoteActionCurrent,
  isRemoteLoadCurrent,
  parseRemoteRevoke,
  parseRemoteStatus,
  remoteAccessView,
  remoteActionDone,
  remoteActionFailed,
  remoteLoadFail,
  remoteLoadOk,
  resetRemoteAccess,
  type RemoteAccessState,
  type RemoteActionKind,
  type RemoteActionResult,
} from "./remoteAccess";
import { helperPollDelay } from "./helperInstall";
import {
  hostUpdateState,
  parseHostPing,
  updateAppliedMessage,
  type HostPing,
  type HostUpdateInfo,
  type UpdateCheckResult,
} from "./updateModel";
import {
  INITIAL_UPDATE_ACTION,
  beginUpdateApply,
  isUpdateCurrent,
  updateApplyDone,
  updateApplyFailed,
  updateView,
  type UpdateActionState,
} from "./updateAction";
import {
  INITIAL_OPEN_BROWSER_SETUP,
  OPEN_BROWSER_INSTALL_KINDS,
  beginOpenBrowserEnsure,
  beginOpenBrowserInstall,
  beginOpenBrowserStatus,
  cancelOpenBrowserEnsure,
  isOpenBrowserEnsureCurrent,
  isOpenBrowserInstallCurrent,
  isOpenBrowserStatusCurrent,
  mergeOpenBrowserEnsureStatus,
  mergeOpenBrowserInstallStatus,
  openBrowserCheckFailed,
  openBrowserEnsureNotice,
  openBrowserEnsureSettled,
  openBrowserInstallDone,
  openBrowserInstallFailed,
  openBrowserInstallNotice,
  openBrowserSetupView,
  retryOpenBrowserInstall,
  type OpenBrowserInstallKind,
  type OpenBrowserInstallPayload,
  type OpenBrowserNotice,
  type OpenBrowserSetupState,
} from "./openBrowserSetup";
import { Tour } from "./Tour";
import { TOUR_DONE_KEY } from "./tourModel";
import {
  defaultRailHidden,
  isOptionalRailId,
  parseRailHidden,
  toggleRailHidden,
} from "./rail";
import { groupThreadsByProject, threadProjectRoot } from "./sidebarGroups";
import { ReplyQuoteChip, ReplyStrip } from "./ReplyStrip";
import {
  beginReplyClaim,
  forgetReplyClaim,
  INITIAL_REPLY_CLAIMS,
  releaseReplyClaim,
  replyExcerpt,
  replyQuoteOf,
  replyStripLabel,
  withReplyQuote,
  type ReplyClaimState,
  type ReplyTarget,
} from "./replyQuote";
import { parseHostUsage, usageStatusChip, type HostUsage } from "./usage";
import { TasksPage } from "./TasksPage";
import { taskKey, taskStartLabel, type TaskReport, type TaskStart } from "./tasks";
import {
  attachmentKindForName,
  attachmentSupport,
  attachmentSupportMessage,
  readFileBase64,
  splitAttachmentMarkers,
  withAttachmentMarkers,
  type PendingAttachment,
} from "./attachments";
import { SurfaceIcon } from "./SurfaceIcon";
import { SurfaceLauncher } from "./SurfaceLauncher";
import type { PermissionMode } from "./permissions";
import {
  chooserGateLock,
  initialChooserGate,
  projectChoiceView,
  projectInitials,
  projectParentPath,
  reduceChooserGate,
  type ChooserGateEvent,
  type ChooserGateState,
} from "./projects";
import {
  INITIAL_CHOOSER_ACTION,
  beginChooserAction,
  chooserActionDone,
  chooserActionFailed,
  chooserActionView,
  clearChooserActionError,
  isChooserActionCurrent,
  resetChooserAction,
  type ChooserActionKind,
  type ChooserActionState,
} from "./chooserAction";
import { HiddenProjectsSection } from "./HiddenProjectsSection";
import {
  hideProject,
  parseHiddenProjects,
  projectDisplayLabels,
  showProject,
  sortHiddenProjects,
  type HiddenProject,
} from "./hiddenProjects";
import { profileOptionLabel, profileSwitchMessage } from "./profiles";
import { formatRelativeTime } from "./relativeTime";
import {
  activeFileMention,
  activeSkillMention,
  applyMention,
  applySkillMention,
  composerFieldRows,
  composerSelectionKey,
  composerSendState,
  effortsForModel,
  pickComposerValue,
  requestedEffort,
  resolveComposerSelection,
  shouldQueueSubmit,
  stepComposerEffort,
  type ComposerCatalog,
} from "./composer";
import {
  beginComposerSend,
  cancelComposerHandoff,
  composerSendAwaiting,
  composerSendChecking,
  composerSendConfirmHandoff,
  composerSendDelivery,
  composerSendDelivering,
  composerSendDone,
  composerSendDraftOf,
  composerSendFailed,
  composerSendThread,
  composerSendView,
  editComposerSendPrompt,
  isComposerSendCurrent,
  resetComposerSend,
  retryComposerSend,
  type ComposerHandoff,
  type ComposerSendDelivery,
  type ComposerSendReply,
  type ComposerSendState,
  INITIAL_COMPOSER_SEND,
} from "./composerSend";
import {
  isUnsentDraftKey,
  NEW_THREAD_DRAFT_KEY,
  restoreDraftSlot,
} from "./drafts";
import { notifyNewInteractions, workspaceInBackground } from "./notifications";
import {
  defaultMcpSyncHarnesses,
  defaultSkillPublishTarget,
  filterHarnessConfigs,
  filterLocalSkills,
  filterMentionSkills,
  filterMcpServers,
  localStateCounts,
  mcpAdoptionSource,
  mcpRestoreSummary,
  mcpSyncHarnessChoices,
  mcpSyncSummary,
  skillPublishSummary,
  skillSourceLabel,
  type McpSyncHarnessId,
} from "./skills";
import {
  globalErrorBanner,
  harnessPreviewModel,
  initialHostHealth,
  isTransportError,
  reduceHostHealth,
  shouldRetryBootProbe,
  transportDetailMessage,
} from "./hostHealth";
import { BootSurface } from "./BootSurface";
import { workspaceSurface } from "./surfaceModel";
import {
  INITIAL_PANEL_LOAD,
  beginPanelLoad,
  cancelPanelLoad,
  clearPanelLoadError,
  isPanelLoadCurrent,
  panelLoadFail,
  panelLoadKey,
  panelLoadOk,
  panelLoadView,
  resetPanelLoad,
  type PanelLoadState,
} from "./panelLoad";
import {
  INITIAL_TRANSCRIPT_LOAD,
  beginTranscriptOpen,
  beginTranscriptResolve,
  isTranscriptOpenCurrent,
  resetTranscriptLoad,
  transcriptLoadFailed,
  transcriptLoadView,
  transcriptLoaded,
  transcriptResolveFailed,
  type TranscriptLoadState,
} from "./transcriptLoad";
import {
  INITIAL_SIDE_CHAT,
  beginSideChatOpen,
  closeSideChat,
  isSideChatCurrent,
  sideChatFailed,
  sideChatLoaded,
  sideChatThreadDeleted,
  sideChatView,
  type SideChatState,
} from "./sideChatLoad";
import {
  INITIAL_SESSION_LOAD,
  beginSessionImport,
  beginSessionList,
  closeSessionResume,
  isSessionImportCurrent,
  isSessionListCurrent,
  openSessionResume,
  sessionImportDone,
  sessionImportFailed,
  sessionKey,
  sessionListFailed,
  sessionListLoaded,
  sessionLoadView,
  type SessionLoadState,
} from "./sessionLoad";
import {
  INITIAL_TURN_POLL,
  beginTurnPoll,
  ensureTurnPoll,
  reduceTurnPoll,
  stopTurnPoll,
  type TurnPollEvent,
  type TurnPollState,
} from "./turnPollModel";
import { workedForTurn, workingForLabel } from "./turnStatus";
import {
  canMergePr,
  canSaveQueuedEdit,
  canSubmitCommit,
  canSubmitPrReview,
  checkStatusLabel,
  checkStatusTone,
  formatGhAuthSummary,
  formatPushTargetLabel,
  overallChecksTone,
  summarizeChecks,
} from "./checksModel";
import { freshTurnRejection, turnRejectionNotice } from "./turnRejection";
import { WorkerDock } from "./WorkerDock";
import { WorkerPane } from "./WorkerPane";
import { workerPaneState, workerPaneTasks } from "./workerPaneModel";
import { mergeSubagentRoster, subagentKey } from "./workerDockModel";
import { SubagentRun } from "./SubagentRun";
import { mergeTranscriptRuns, turnSubagentRuns } from "./subagentRunModel";
import {
  AUTOMATION_TEMPLATES,
  applyAutomationTemplate,
  blankAutomationForm,
  filterSchedules,
  formatScheduleTimestamp,
  scheduleCounts,
  scheduleRunSource,
  scheduleThreadLabel,
  validateScheduleForm,
  type ScheduleForm,
} from "./automations";
import {
  request,
  subscribeTransportHealth,
  type Approval,
  type AuditEvent,
  type Checkpoint,
  type CheckpointDiff,
  type EffortCatalog,
  type FileListing,
  type FileMutationResult,
  type FilePreview,
  type GrepListing,
  type GrepMatch,
  type GitBranchList,
  type GitChecksReport,
  type GitCommitResult,
  type GitPrCreateResult,
  type GitPrMergeMethod,
  type GitPrMergeResult,
  type GitPrReviewAction,
  type GitPrReviewResult,
  type GitPushResult,
  type GitSettings,
  type GitSwitchResult,
  type GitWorkflowStatus,
  type Harness,
  type HarnessProfile,
  type LocalImportReport,
  type Message,
  type MessagesPage,
  type McpRestoreResult,
  type McpSyncResult,
  type ModelCatalog,
  type OrchestrationRun,
  type FolderPickStart,
  type FolderPickStatus,
  type OpenBrowserEnsureResult,
  type OpenBrowserInstallResult,
  type OpenBrowserStatus,
  type ProjectChoice,
  type ProjectCreateResult,
  type ProjectListRow,
  type ProfileCatalog,
  type InterruptResult,
  type QueueDrainResult,
  type QueueEditResult,
  type QueueEntry,
  type HandoffPreview,
  type LatestDiff,
  type ReviewNote,
  type ReviewNotesPage,
  type QueuePage,
  type QuestionRequest,
  type RetryableTurn,
  type ScheduleRow,
  type ScheduleRun,
  type SchedulesPage,
  type SkillPublishResult,
  type SkillTargetsPage,
  type SkillTarget,
  type SessionSummary,
  type SteerResult,
  type SteerStatus,
  type Subagent,
  type Thread,
  type ThreadSummary,
  type UsageReport,
  type Worktree,
} from "./catalog";
import {
  TAB_GROUP_COLORS,
  auditTabs,
  closeTab as closeTabAction,
  closeTabGroup as closeTabGroupAction,
  closeTabs as closeTabsAction,
  closeTabsMatching,
  discardTab as discardTabAction,
  duplicateTab as duplicateTabAction,
  focusTab as focusTabAction,
  grantOrigin,
  groupSelectedTabs as groupSelectedTabsAction,
  groupTabs as groupTabsAction,
  hasSessionsPermission,
  hasTabGroupsPermission,
  listGrants,
  moveTab as moveTabAction,
  moveTabToWindow as moveTabToWindowAction,
  moveTabsToGroup as moveTabsToGroupAction,
  newTab as newTabAction,
  normalizeTabUrl,
  openSearch as openSearchAction,
  openUrl as openUrlAction,
  originOf,
  readActiveTab,
  readTab,
  readTabGroups,
  readTabs,
  readWindows,
  reloadTab as reloadTabAction,
  renameTab as renameTabAction,
  requestSessionsPermission,
  requestTabGroupsPermission,
  revokeOrigin,
  setMuted as setMutedAction,
  setPinned as setPinnedAction,
  undoTabAction,
  ungroupTabs as ungroupTabsAction,
  updateTabGroup as updateTabGroupAction,
  updateTabUrl as updateTabUrlAction,
  type Snapshot,
  type TabActionKind,
  type TabGroupColor,
  type TabGroupInfo,
  type TabInfo,
  type TabWindowInfo,
} from "./browser";
import {
  TAB_ACTIVITY_STORAGE_KEY,
  applyTabUpdate,
  createTabActivity,
  markTabClosed,
  mergeTabActivity,
  parseStoredTabActivity,
  reconcileTabActivity,
  rememberTabActivity,
  tabActivityLabel,
  tabActivityStatusLabel,
  type TabActivityEntry,
  type TabActivityKind,
} from "./tabActivity";
import {
  INITIAL_TAB_ACTION,
  beginTabAction,
  clearTabActionFailure,
  isTabActionCurrent,
  resetTabActions,
  retryTabAction,
  tabActionDone,
  tabActionFailed,
  tabActionKey,
  tabActionView,
  tabGroupKey,
  tabRowKey,
  revokeOriginKey,
  activityTabKey,
  type TabActionPayload,
  type TabActionState,
} from "./tabAction";
import {
  TAB_GROUP_COLOR_HEX,
  defaultGroupName,
  groupChoicesForTabs,
  groupNameError,
  tabGroupTitle,
  tabListSections,
  windowNumber,
} from "./tabGroupAction";
import type { RichOpenUrlResult } from "./RichUiBlock";
import {
  TAB_MENTION_BLOCK_BYTES,
  TAB_MENTION_TOTAL_BYTES,
  findTabMentions,
  splitTabContexts,
  tabContextBlock,
  tabContextRef,
  tabMentionValue,
  withTabContexts,
  type TabContextChip,
} from "./tabMentions";

type ProjectSettings = {
  name: string;
  model: string;
  effort: string;
};

type LaunchDefaults = {
  harness: string;
  model: string;
  effort: string;
};

/// The Session settings API key save payload: Try again replays this exact
/// provider and key even after the field or the harness selection moved.
type ApiKeySavePayload = {
  provider: string;
  key: string;
};

function parseLaunchDefaults(value: unknown): LaunchDefaults {
  if (!value || typeof value !== "object") {
    return { harness: "", model: "", effort: "" };
  }
  const record = value as Record<string, unknown>;
  return {
    harness: typeof record.harness === "string" ? record.harness : "",
    model: typeof record.model === "string" ? record.model : "",
    effort: typeof record.effort === "string" ? record.effort : "",
  };
}

type HarnessSelection = { model: string; effort: string };

function parseHarnessSelections(value: unknown): Record<string, HarnessSelection> {
  if (!value || typeof value !== "object") return {};
  const parsed: Record<string, HarnessSelection> = {};
  for (const [key, entry] of Object.entries(value).slice(0, 64)) {
    if (!key || !entry || typeof entry !== "object") continue;
    const record = entry as Record<string, unknown>;
    parsed[key] = {
      model: typeof record.model === "string" ? record.model : "",
      effort: typeof record.effort === "string" ? record.effort : "",
    };
  }
  return parsed;
}

function parseProjectSettings(value: unknown): Record<string, ProjectSettings> {
  if (!value || typeof value !== "object") return {};
  const parsed: Record<string, ProjectSettings> = {};
  for (const [key, entry] of Object.entries(value).slice(0, 200)) {
    if (!key || !entry || typeof entry !== "object") continue;
    const record = entry as Record<string, unknown>;
    parsed[key] = {
      name: typeof record.name === "string" ? record.name : "",
      model: typeof record.model === "string" ? record.model : "",
      effort: typeof record.effort === "string" ? record.effort : "",
    };
  }
  return parsed;
}

const FILE_LIST_LIMIT = 2000;

/// The composer's microphone mark: one flat stroke, colored by the button.
function DictateGlyph() {
  return (
    <svg
      aria-hidden
      width="16"
      height="16"
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <rect x="5.75" y="2" width="4.5" height="7.5" rx="2.25" />
      <path d="M3.5 7.5a4.5 4.5 0 0 0 9 0" />
      <path d="M8 12v2" />
    </svg>
  );
}

/// The static Stop square shown while dictation records.
function DictateStopGlyph() {
  return (
    <svg aria-hidden width="16" height="16" viewBox="0 0 16 16" fill="currentColor">
      <rect x="4.5" y="4.5" width="7" height="7" rx="1" />
    </svg>
  );
}

function FileKindIcon({ path }: { path: string }) {
  switch (fileIconKind(path)) {
    case "lock":
      return <LockClosedIcon aria-hidden width={13} height={13} />;
    case "config":
      return <GearIcon aria-hidden width={13} height={13} />;
    case "image":
      return <ImageIcon aria-hidden width={13} height={13} />;
    case "table":
      return <TableIcon aria-hidden width={13} height={13} />;
    case "docs":
      return <ReaderIcon aria-hidden width={13} height={13} />;
    case "code":
      return <CodeIcon aria-hidden width={13} height={13} />;
    case "text":
      return <FileTextIcon aria-hidden width={13} height={13} />;
    default:
      return <FileIcon aria-hidden width={13} height={13} />;
  }
}

const RIGHT_TABS = [
  { id: "files", label: "Files", badge: "F" },
  { id: "changes", label: "Changes", badge: "D" },
  { id: "checks", label: "Checks", badge: "K" },
  { id: "terminal", label: "Terminal", badge: "T" },
  { id: "worktrees", label: "Worktrees", badge: "W" },
  { id: "usage", label: "Usage", badge: "U" },
  { id: "activity", label: "Activity", badge: "A" },
  { id: "agents", label: "Agents", badge: "G" },
] as const;

type RightTab = (typeof RIGHT_TABS)[number]["id"] | "side" | "worker";

const roleLabels: Record<string, string> = {
  user: "You",
  assistant: "Assistant",
  reasoning: "Thought",
  shell: "Terminal",
  "shell-output": "Output",
  diff: "Changes",
  tool: "Tool",
};

function roleLabel(role: string) {
  return roleLabels[role] ?? "Message";
}

function TranscriptMessage({
  message,
  workedFor,
  onUsePrompt,
  onOpenUrl,
  onReply,
}: {
  message: Message;
  workedFor?: string | null;
  onUsePrompt?: (prompt: string) => void;
  onOpenUrl?: (url: string) => unknown;
  onReply?: (message: Message) => void;
}) {
  if (message.role === "reasoning") {
    return (
      <ReasoningRow
        messageId={message.id}
        text={message.text}
        anchorKey={`reasoning:${message.id}`}
      />
    );
  }
  return (
    <ConversationMessage
      message={message}
      workedFor={workedFor}
      onUsePrompt={onUsePrompt}
      onOpenUrl={onOpenUrl}
      onReply={onReply}
    />
  );
}

function ConversationMessage({
  message,
  workedFor,
  onUsePrompt,
  onOpenUrl,
  onReply,
}: {
  message: Message;
  workedFor?: string | null;
  onUsePrompt?: (prompt: string) => void;
  onOpenUrl?: (url: string) => unknown;
  onReply?: (message: Message) => void;
}) {
  const [copyState, setCopyState] = useState<"idle" | "copied" | "failed" | "unavailable">(
    "idle",
  );
  const copyTimer = useRef<number | null>(null);
  useEffect(
    () => () => {
      if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
    },
    [],
  );
  const flash = (state: "copied" | "failed" | "unavailable") => {
    setCopyState(state);
    if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
    copyTimer.current = window.setTimeout(() => {
      setCopyState("idle");
      copyTimer.current = null;
    }, 1500);
  };
  const copy = async () => {
    if (!navigator.clipboard) {
      flash("unavailable");
      return;
    }
    try {
      await navigator.clipboard.writeText(message.text);
      flash("copied");
    } catch {
      flash("failed");
    }
  };
  const copyLabel =
    copyState === "copied"
      ? "Copied"
      : copyState === "failed"
        ? "Copy failed"
        : copyState === "unavailable"
          ? "Copy unavailable"
          : "Copy";
  const copyAccessibleLabel =
    copyState === "idle"
      ? message.role === "assistant"
        ? "Copy assistant message"
        : "Copy message"
      : copyLabel;
  const isConversational = message.role === "user" || message.role === "assistant";
  // A sent reply's quote is for the agent; the user sees it as one compact line
  // and the user's own words fill the bubble.
  const replyQuote = message.role === "user" ? replyQuoteOf(message.text) : null;
  const messageText = replyQuote?.rest ?? message.text;
  const tabBody =
    message.role === "user"
      ? splitTabContexts(messageText)
      : { text: messageText, tabs: [] as TabContextChip[], blocks: [] as string[] };
  const body =
    message.role === "user"
      ? splitAttachmentMarkers(tabBody.text)
      : { text: messageText, attachments: [] as PendingAttachment[] };
  const copyButton = (
    <button
      type="button"
      className="message-copy"
      data-action="copy-message"
      data-message-id={message.id}
      aria-label={copyAccessibleLabel}
      aria-live="polite"
      onMouseDown={(event) => event.preventDefault()}
      onClick={() => void copy()}
    >
      {copyLabel}
    </button>
  );
  const replyButton =
    onReply && isConversational ? (
      <button
        type="button"
        className="message-action"
        data-action="reply-message"
        data-message-id={message.id}
        aria-label={
          message.role === "assistant"
            ? "Reply to assistant message"
            : "Reply to your message"
        }
        onMouseDown={(event) => event.preventDefault()}
        onClick={() => onReply(message)}
      >
        Reply
      </button>
    ) : null;
  const attachments =
    body.attachments.length > 0 ? (
      <ul className="transcript__attachments" data-transcript-attachments>
        {body.attachments.map((attachment) => (
          <li
            key={attachment.path}
            className="transcript__attachment"
            data-transcript-attachment={attachment.kind}
            title={attachment.path}
          >
            {attachment.kind === "image" ? (
              <ImageIcon aria-hidden width={12} height={12} />
            ) : (
              <FileTextIcon aria-hidden width={12} height={12} />
            )}
            <span>{attachment.name}</span>
          </li>
        ))}
      </ul>
    ) : null;
  const tabMentions =
    tabBody.tabs.length > 0 ? (
      <ul className="transcript__attachments" data-transcript-tabs>
        {tabBody.tabs.map((tab, index) => (
          <li
            key={`${tab.url}-${index}`}
            className="transcript__attachment transcript__tab-mention"
            data-transcript-tab
            data-transcript-tab-unread={tab.hasText ? undefined : "true"}
            title={tab.url}
          >
            <GlobeIcon aria-hidden width={12} height={12} />
            <span>{tab.title || tab.origin || tab.url}</span>
            {tab.injectionSignals.length > 0 ? (
              <span className="transcript__tab-warning" data-transcript-tab-warning>
                possible injection
              </span>
            ) : null}
          </li>
        ))}
      </ul>
    ) : null;
  return (
    <article
      className={`transcript__message transcript__message--${message.role}`}
      data-role={message.role}
      data-anchor-key={`message:${message.id}`}
    >
      {message.role === "assistant" ? (
        <div className="transcript__assistant-head">
          {workedFor ? (
            <span className="transcript__worked">
              Worked for {workedFor}
              <ChevronRightIcon aria-hidden width={12} height={12} />
            </span>
          ) : (
            <span />
          )}
          <div className="transcript__message-actions">
            {copyButton}
            {replyButton}
          </div>
        </div>
      ) : null}
      {isConversational ? (
        <h3 className="sr-only">{roleLabel(message.role)}</h3>
      ) : (
        <div className="transcript__message-header">
          <h3>{roleLabel(message.role)}</h3>
        </div>
      )}
      {message.role === "user" ? (
        <>
          <div className="transcript__bubble" data-user-bubble>
            {replyQuote ? <ReplyQuoteChip quote={replyQuote} /> : null}
            <MessageBody
              text={body.text}
              role={message.role}
              onUsePrompt={onUsePrompt}
              onOpenUrl={onOpenUrl}
            />
            {attachments}
            {tabMentions}
          </div>
          <div className="transcript__message-actions" data-message-actions>
            {copyButton}
            {replyButton}
          </div>
        </>
      ) : (
        <>
          <MessageBody
            text={body.text}
            role={message.role}
            onUsePrompt={onUsePrompt}
            onOpenUrl={onOpenUrl}
          />
          {attachments}
          {tabMentions}
        </>
      )}
    </article>
  );
}

function isCloseAction(kind: TabActionKind) {
  return kind === "close_tab" || kind === "close_tabs" || kind === "close_tabs_matching";
}

function tabClosePreview(targets: TabInfo[]) {
  const windowIds = Array.from(new Set(targets.map((tab) => tab.windowId)));
  const names = targets.slice(0, 3).map((tab) => tab.title || tab.url || "Untitled");
  const rest = targets.length - names.length;
  const where =
    windowIds.length === 1 ? `window ${windowIds[0]}` : `windows ${windowIds.join(", ")}`;
  return `Close ${countLabel(targets.length, "tab")} in ${where}: ${names.join(", ")}${
    rest > 0 ? `, and ${rest} more` : ""
  }`;
}

function countLabel(count: number, singular: string, plural = `${singular}s`) {
  return `${count} ${count === 1 ? singular : plural}`;
}

function workspaceName(path: string) {
  const clean = path.trim().replace(/[\\/]+$/, "");
  if (!clean) return "Workspace";
  const segment = clean.split(/[\\/]/).pop();
  return segment || clean;
}

function diffStats(diff: string | null) {
  if (!diff) return { files: 0, additions: 0, deletions: 0 };
  let files = 0;
  let additions = 0;
  let deletions = 0;
  for (const line of diff.split("\n")) {
    if (line.startsWith("diff --git ")) files += 1;
    else if (line.startsWith("+") && !line.startsWith("+++")) additions += 1;
    else if (line.startsWith("-") && !line.startsWith("---")) deletions += 1;
  }
  return { files, additions, deletions };
}

type HostStatusPayload = {
  permission_ceiling?: string;
  usage?: unknown;
};

type DirectReply = {
  ok?: boolean;
  error?: string;
  response?: { ok?: boolean; result?: unknown; error?: { message?: string } };
};

/// Health probes talk to the service worker directly so they do not emit
/// transport-health events back into the page. The explicit host-health
/// reducer remains the single owner of reachability state.
async function sendDirectRequest<T>(
  command: string,
  args: Record<string, unknown> = {},
): Promise<T> {
  let reply: DirectReply | null = null;
  try {
    reply = (await chrome.runtime.sendMessage({
      type: "baton-request",
      request: { v: 1, kind: "request", id: 1, command, args },
    })) as DirectReply | null;
  } catch (caught) {
    throw new Error(String(caught));
  }
  if (!reply?.ok) throw new Error(reply?.error ?? "bridge error");
  if (!reply.response?.ok) {
    throw new Error(reply.response?.error?.message ?? "host error");
  }
  return reply.response.result as T;
}

/// Owns one panel load state in a ref and publishes its projection to React.
/// The ref is the source of truth for async reply checks, so a reply can be
/// validated as the newest request before it touches state or the UI.
function usePanelLoadController() {
  const stateRef = useRef<PanelLoadState>(INITIAL_PANEL_LOAD);
  const [state, setState] = useState<PanelLoadState>(INITIAL_PANEL_LOAD);
  function commit(next: PanelLoadState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(key: string) {
      const next = beginPanelLoad(stateRef.current, key);
      commit(next.state);
      return next.requestId;
    },
    ok(requestId: number) {
      commit(panelLoadOk(stateRef.current, requestId));
    },
    fail(requestId: number, error: string) {
      commit(panelLoadFail(stateRef.current, requestId, error));
    },
    cancel(requestId: number) {
      commit(cancelPanelLoad(stateRef.current, requestId));
    },
    reset() {
      commit(resetPanelLoad(stateRef.current));
    },
    clearErrorIf(predicate: (error: string) => boolean) {
      const current = stateRef.current;
      if (current.phase !== "error" || !current.error || !predicate(current.error)) return;
      commit(clearPanelLoadError(current));
    },
    isCurrent(requestId: number) {
      return isPanelLoadCurrent(stateRef.current, requestId);
    },
  };
}

/// Owns the side chat load state in a ref and publishes its projection to
/// React. The ref is the source of truth for async reply checks, so a stale
/// messages reply is dropped before it paints the wrong chat or clears the
/// spinner of a newer Side click.
function useSideChatController() {
  const stateRef = useRef<SideChatState>(INITIAL_SIDE_CHAT);
  const [state, setState] = useState<SideChatState>(INITIAL_SIDE_CHAT);
  function commit(next: SideChatState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    open(threadId: string) {
      const next = beginSideChatOpen(stateRef.current, threadId);
      commit(next.state);
      return next.requestId;
    },
    loaded(requestId: number) {
      commit(sideChatLoaded(stateRef.current, requestId));
    },
    failed(requestId: number, error: string) {
      commit(sideChatFailed(stateRef.current, requestId, error));
    },
    close() {
      commit(closeSideChat(stateRef.current));
    },
    threadDeleted(threadId: string) {
      commit(sideChatThreadDeleted(stateRef.current, threadId));
    },
    isCurrent(requestId: number) {
      return isSideChatCurrent(stateRef.current, requestId);
    },
  };
}

/// Owns the transcript open state in a ref and publishes its projection to
/// React. The ref is the source of truth for async reply checks, so a stale
/// history or imported reply is dropped before it switches the thread or
/// clears the pending line and spinner of a newer open.
function useTranscriptLoadController() {
  const stateRef = useRef<TranscriptLoadState>(INITIAL_TRANSCRIPT_LOAD);
  const [state, setState] = useState<TranscriptLoadState>(INITIAL_TRANSCRIPT_LOAD);
  function commit(next: TranscriptLoadState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    open(threadId: string) {
      const next = beginTranscriptOpen(stateRef.current, threadId);
      commit(next.state);
      return next.requestId;
    },
    resolve(pendingId: string) {
      const next = beginTranscriptResolve(stateRef.current, pendingId);
      commit(next.state);
      return next.requestId;
    },
    loaded(threadId: string) {
      commit(transcriptLoaded(stateRef.current, threadId));
    },
    failed(threadId: string) {
      commit(transcriptLoadFailed(stateRef.current, threadId));
    },
    resolveFailed(requestId: number) {
      commit(transcriptResolveFailed(stateRef.current, requestId));
    },
    reset() {
      commit(resetTranscriptLoad(stateRef.current));
    },
    isCurrent(requestId: number) {
      return isTranscriptOpenCurrent(stateRef.current, requestId);
    },
  };
}

/// Owns the Agents session list and import state in a ref and publishes its
/// projection to React. The ref is the source of truth for async reply
/// checks, so a stale sessions or session-import reply is dropped before it
/// paints the list, clears a spinner, or opens the wrong thread.
function useSessionLoadController() {
  const stateRef = useRef<SessionLoadState>(INITIAL_SESSION_LOAD);
  const [state, setState] = useState<SessionLoadState>(INITIAL_SESSION_LOAD);
  function commit(next: SessionLoadState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    beginList() {
      const next = beginSessionList(stateRef.current);
      commit(next.state);
      return next.requestId;
    },
    listLoaded(requestId: number) {
      commit(sessionListLoaded(stateRef.current, requestId));
    },
    listFailed(requestId: number, error: string) {
      commit(sessionListFailed(stateRef.current, requestId, error));
    },
    isListCurrent(requestId: number) {
      return isSessionListCurrent(stateRef.current, requestId);
    },
    beginImport(key: string, fromResume: boolean) {
      const next = beginSessionImport(stateRef.current, key, fromResume);
      if (!next) return null;
      commit(next.state);
      return next.requestId;
    },
    importDone(requestId: number) {
      commit(sessionImportDone(stateRef.current, requestId));
    },
    importFailed(requestId: number, error: string) {
      commit(sessionImportFailed(stateRef.current, requestId, error));
    },
    isImportCurrent(requestId: number) {
      return isSessionImportCurrent(stateRef.current, requestId);
    },
    openResume() {
      commit(openSessionResume(stateRef.current));
    },
    closeResume() {
      commit(closeSessionResume(stateRef.current));
    },
  };
}

/// Owns one read-only list load in a ref and publishes its projection to
/// React. The ref is the source of truth for async reply checks, so a stale
/// project-list or threads reply never paints or clears a newer spinner.
function useListLoadController(initial: ListLoadState = INITIAL_LIST_LOAD) {
  const stateRef = useRef<ListLoadState>(initial);
  const [state, setState] = useState<ListLoadState>(initial);
  function commit(next: ListLoadState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin() {
      const next = beginListLoad(stateRef.current);
      commit(next.state);
      return next.requestId;
    },
    pending() {
      commit(beginListLoad(stateRef.current).state);
    },
    ok(requestId: number) {
      commit(listLoadOk(stateRef.current, requestId));
    },
    fail(requestId: number, error: string) {
      commit(listLoadFail(stateRef.current, requestId, error));
    },
    reset() {
      commit(resetListLoad(stateRef.current));
    },
    clearErrorIf(predicate: (error: string) => boolean) {
      const current = stateRef.current;
      if (current.phase !== "error" || !current.error || !predicate(current.error)) {
        return;
      }
      commit(clearListLoadError(current));
    },
    clearError() {
      commit(clearListLoadError(stateRef.current));
    },
    isCurrent(requestId: number) {
      return isListLoadCurrent(stateRef.current, requestId);
    },
  };
}

/// Owns the Settings Remote access panel in a ref so a late status read or
/// action reply never overwrites a newer snapshot, clears a newer spinner, or
/// paints an error.
function useRemoteAccessController() {
  const stateRef = useRef<RemoteAccessState>(INITIAL_REMOTE_ACCESS);
  const [state, setState] = useState<RemoteAccessState>(INITIAL_REMOTE_ACCESS);
  function commit(next: RemoteAccessState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    beginLoad() {
      const next = beginRemoteLoad(stateRef.current);
      commit(next.state);
      return next.requestId;
    },
    loadOk(requestId: number, status: ReturnType<typeof parseRemoteStatus>) {
      commit(remoteLoadOk(stateRef.current, requestId, status));
    },
    loadFail(requestId: number, detail: string) {
      commit(remoteLoadFail(stateRef.current, requestId, detail));
    },
    isLoadCurrent(requestId: number) {
      return isRemoteLoadCurrent(stateRef.current, requestId);
    },
    begin(kind: RemoteActionKind, target?: string) {
      const next = beginRemoteAction(stateRef.current, kind, target);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    done(requestId: number, result: RemoteActionResult) {
      commit(remoteActionDone(stateRef.current, requestId, result));
    },
    fail(requestId: number, detail: string) {
      commit(remoteActionFailed(stateRef.current, requestId, detail));
    },
    isActionCurrent(requestId: number) {
      return isRemoteActionCurrent(stateRef.current, requestId);
    },
    reset() {
      commit(resetRemoteAccess(stateRef.current));
    },
  };
}

/// Owns the sidebar Settle and Unsettle row actions in a ref so a reply for an
/// older request never clears a newer row spinner or sets an error, and two
/// rows can settle independently.
function useThreadArchiveController() {
  const stateRef = useRef<ThreadArchiveState>(INITIAL_THREAD_ARCHIVE);
  const [state, setState] = useState<ThreadArchiveState>(INITIAL_THREAD_ARCHIVE);
  function commit(next: ThreadArchiveState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(threadId: string, archive: boolean) {
      const next = beginThreadArchive(stateRef.current, threadId, archive);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    done(threadId: string, requestId: number) {
      commit(threadArchiveDone(stateRef.current, threadId, requestId));
    },
    fail(threadId: string, requestId: number, message: string) {
      commit(threadArchiveFailed(stateRef.current, threadId, requestId, message));
    },
    isCurrent(threadId: string, requestId: number) {
      return isThreadArchiveCurrent(stateRef.current, threadId, requestId);
    },
  };
}

/// Owns the goal chip and banner actions in a ref so a reply for an older
/// request never clears a newer thread spinner or sets an error, and two
/// threads can change their goal independently.
function useGoalActionController() {
  const stateRef = useRef<GoalActionState>(INITIAL_GOAL_ACTION);
  const [state, setState] = useState<GoalActionState>(INITIAL_GOAL_ACTION);
  function commit(next: GoalActionState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(threadId: string, action: GoalAction) {
      const next = beginGoalAction(stateRef.current, threadId, action);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    done(threadId: string, requestId: number) {
      commit(goalActionDone(stateRef.current, threadId, requestId));
    },
    fail(
      threadId: string,
      requestId: number,
      action: GoalAction,
      objective: string | null,
      message: string,
    ) {
      commit(
        goalActionFailed(
          stateRef.current,
          threadId,
          requestId,
          action,
          objective,
          message,
        ),
      );
    },
    isCurrent(threadId: string, requestId: number) {
      return isGoalActionCurrent(stateRef.current, threadId, requestId);
    },
  };
}

/// Owns the composer branch picker switch in a ref so a reply for an older
/// request never clears a newer spinner or shows a stale error, a repeat
/// select while a switch runs is dropped, and Try again replays the exact
/// branch the user chose.
function useBranchSwitchController() {
  const stateRef = useRef<BranchSwitchState>(INITIAL_BRANCH_SWITCH);
  const [state, setState] = useState<BranchSwitchState>(INITIAL_BRANCH_SWITCH);
  function commit(next: BranchSwitchState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(payload: BranchSwitchPayload) {
      const next = beginBranchSwitch(stateRef.current, payload);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    done(requestId: number) {
      commit(branchSwitchDone(stateRef.current, requestId));
    },
    fail(requestId: number, message: string) {
      commit(branchSwitchFailed(stateRef.current, requestId, message));
    },
    isCurrent(requestId: number) {
      return isBranchSwitchCurrent(stateRef.current, requestId);
    },
    clearFailure() {
      commit(clearBranchSwitchFailure(stateRef.current));
    },
    reset() {
      commit(resetBranchSwitch(stateRef.current));
    },
  };
}

/// Owns the Automations schedule actions in a ref so each schedule row keeps
/// its own spinner and failure: a reply for an older request never clears a
/// newer row spinner or sets an error, and two rows can act at the same time.
function useScheduleActionController() {
  const stateRef = useRef<ScheduleActionState>(INITIAL_SCHEDULE_ACTION);
  const [state, setState] = useState<ScheduleActionState>(INITIAL_SCHEDULE_ACTION);
  function commit(next: ScheduleActionState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(key: string, action: ScheduleAction) {
      const next = beginScheduleAction(stateRef.current, key, action);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    done(key: string, requestId: number) {
      commit(scheduleActionDone(stateRef.current, key, requestId));
    },
    fail(
      key: string,
      requestId: number,
      action: ScheduleAction,
      message: string,
    ) {
      commit(
        scheduleActionFailed(stateRef.current, key, requestId, action, message),
      );
    },
    isCurrent(key: string, requestId: number) {
      return isScheduleActionCurrent(stateRef.current, key, requestId);
    },
  };
}

/// Owns the Browser tabs actions in a ref so each control keeps its own
/// spinner and failure: a reply for an older request never clears a newer
/// spinner or sets an error, and two tabs or controls can act at the same
/// time.
function useTabActionController() {
  const stateRef = useRef<TabActionState>(INITIAL_TAB_ACTION);
  const [state, setState] = useState<TabActionState>(INITIAL_TAB_ACTION);
  function commit(next: TabActionState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(payload: TabActionPayload) {
      const next = beginTabAction(stateRef.current, payload);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    retry(key: string) {
      const next = retryTabAction(stateRef.current, key);
      if (next === null) return null;
      commit(next.state);
      return { requestId: next.requestId, payload: next.payload };
    },
    done(key: string, requestId: number) {
      commit(tabActionDone(stateRef.current, key, requestId));
    },
    fail(key: string, requestId: number, message: string) {
      commit(tabActionFailed(stateRef.current, key, requestId, message));
    },
    isCurrent(key: string, requestId: number) {
      return isTabActionCurrent(stateRef.current, key, requestId);
    },
    clearFailure(key: string) {
      commit(clearTabActionFailure(stateRef.current, key));
    },
    view(key: string) {
      return tabActionView(stateRef.current, key);
    },
    reset() {
      commit(resetTabActions(stateRef.current));
    },
  };
}

/// Owns the Thread delete dialog lifecycle in a ref so every await checks the
/// newest confirm run before it moves the dialog, closes it, or shows an
/// error: a repeat confirm is dropped, and Cancel, Escape, the backdrop, and
/// opening another target are ignored while a delete is in flight.
function useThreadDeleteController() {
  const stateRef = useRef<ThreadDeleteState>(INITIAL_THREAD_DELETE);
  const [state, setState] = useState<ThreadDeleteState>(INITIAL_THREAD_DELETE);
  function commit(next: ThreadDeleteState) {
    if (next === stateRef.current) return false;
    stateRef.current = next;
    setState(next);
    return true;
  }
  return {
    state,
    open(target: ThreadSummary) {
      return commit(openThreadDeleteState(stateRef.current, target));
    },
    cancel() {
      return commit(cancelThreadDelete(stateRef.current));
    },
    begin(running: boolean) {
      const next = beginThreadDelete(stateRef.current, running);
      if (!next.started) return null;
      commit(next.state);
      return next.requestId;
    },
    isCurrent(requestId: number) {
      return isThreadDeleteCurrent(stateRef.current, requestId);
    },
    stoppingDone(requestId: number) {
      commit(threadDeleteStoppingDone(stateRef.current, requestId));
    },
    gone(requestId: number) {
      commit(threadDeleteGone(stateRef.current, requestId));
    },
    done(requestId: number) {
      commit(threadDeleteDone(stateRef.current, requestId));
    },
    fail(requestId: number, message: string) {
      commit(threadDeleteFailed(stateRef.current, requestId, message));
    },
  };
}

/// Owns the Settings helper update row in a ref so the manual button and the
/// boot auto-apply share one `update-apply` run: a repeat click is dropped,
/// a reply for an older run never paints, and a failure keeps the row open
/// with the plain error for one retry.
function useUpdateActionController() {
  const stateRef = useRef<UpdateActionState>(INITIAL_UPDATE_ACTION);
  const [state, setState] = useState<UpdateActionState>(INITIAL_UPDATE_ACTION);
  function commit(next: UpdateActionState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(expectedRequestId?: number) {
      const next = beginUpdateApply(stateRef.current, expectedRequestId);
      if (!next.started) return null;
      commit(next.state);
      return next.requestId;
    },
    requestId() {
      return stateRef.current.requestId;
    },
    isCurrent(requestId: number) {
      return isUpdateCurrent(stateRef.current, requestId);
    },
    done(requestId: number, message: string) {
      commit(updateApplyDone(stateRef.current, requestId, message));
    },
    fail(requestId: number, message: string) {
      commit(updateApplyFailed(stateRef.current, requestId, message));
    },
  };
}

/// Owns the three project chooser transitions in a ref so at most one of
/// Open project, Start without a folder, and Select folder runs at a time, a
/// reply or poll for an earlier action never changes the folder or opens the
/// workspace, and a failure keeps the chooser on the same input with the
/// plain error for one retry.
function useChooserActionController() {
  const stateRef = useRef<ChooserActionState>(INITIAL_CHOOSER_ACTION);
  const [state, setState] = useState<ChooserActionState>(INITIAL_CHOOSER_ACTION);
  function commit(next: ChooserActionState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(action: ChooserActionKind) {
      const next = beginChooserAction(stateRef.current, action);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    isCurrent(requestId: number) {
      return isChooserActionCurrent(stateRef.current, requestId);
    },
    done(requestId: number) {
      commit(chooserActionDone(stateRef.current, requestId));
    },
    fail(requestId: number, detail: string) {
      commit(chooserActionFailed(stateRef.current, requestId, detail));
    },
    clearError() {
      commit(clearChooserActionError(stateRef.current));
    },
    reset() {
      commit(resetChooserAction(stateRef.current));
    },
  };
}

/// Owns the composer Send lifecycle in a ref so every await checks the newest
/// run: a repeat Send is dropped, a reply or error that lands after a thread
/// switch paints nothing, and a failed delivery keeps its exact request for
/// Try again. A run still delivering when the user moves to another thread
/// parks its draft in the state, so a late failure puts the unsent text back
/// in its own thread without painting the thread on screen.
function useComposerSendController() {
  const stateRef = useRef<ComposerSendState>(INITIAL_COMPOSER_SEND);
  const [state, setState] = useState<ComposerSendState>(INITIAL_COMPOSER_SEND);
  function commit(next: ComposerSendState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(draftKey: string, draft: string) {
      const next = beginComposerSend(stateRef.current, draftKey, draft);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    checking(requestId: number) {
      commit(composerSendChecking(stateRef.current, requestId));
    },
    awaiting(requestId: number, handoff: ComposerHandoff) {
      commit(composerSendAwaiting(stateRef.current, requestId, handoff));
    },
    delivering(requestId: number) {
      commit(composerSendDelivering(stateRef.current, requestId));
    },
    confirmHandoff(draft: string) {
      const next = composerSendConfirmHandoff(stateRef.current, draft);
      if (!next.started || next.requestId === null) return null;
      commit(next.state);
      return next.requestId;
    },
    thread(requestId: number, threadId: string) {
      commit(composerSendThread(stateRef.current, requestId, threadId));
    },
    delivery(requestId: number, delivery: ComposerSendDelivery) {
      commit(composerSendDelivery(stateRef.current, requestId, delivery));
    },
    done(requestId: number) {
      commit(composerSendDone(stateRef.current, requestId));
    },
    fail(requestId: number, message: string) {
      const outcome = composerSendFailed(stateRef.current, requestId, message);
      commit(outcome.state);
      return outcome.draft;
    },
    promptEdited() {
      commit(editComposerSendPrompt(stateRef.current));
    },
    cancelHandoff() {
      commit(cancelComposerHandoff(stateRef.current));
    },
    retry() {
      const next = retryComposerSend(stateRef.current);
      if (next === null) return null;
      commit(next.state);
      return next;
    },
    isCurrent(requestId: number) {
      return isComposerSendCurrent(stateRef.current, requestId);
    },
    draftOf(requestId: number) {
      return composerSendDraftOf(stateRef.current, requestId);
    },
    reset() {
      commit(resetComposerSend(stateRef.current));
    },
  };
}

/// Owns the Settings account profile switches in a ref so each provider keeps
/// its own spinner and failure: a reply for an older switch never clears a
/// newer one, and two providers can switch independently.
function useProfileActionController() {
  const stateRef = useRef<ProfileActionState>(INITIAL_PROFILE_ACTION);
  const [state, setState] = useState<ProfileActionState>(INITIAL_PROFILE_ACTION);
  function commit(next: ProfileActionState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(key: string, profile: string) {
      const next = beginProfileAction(stateRef.current, key, profile);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    done(key: string, requestId: number) {
      commit(profileActionDone(stateRef.current, key, requestId));
    },
    fail(key: string, requestId: number, message: string) {
      commit(profileActionFailed(stateRef.current, key, requestId, message));
    },
    isCurrent(key: string, requestId: number) {
      return isProfileActionCurrent(stateRef.current, key, requestId);
    },
    pendingKeys() {
      return Object.keys(stateRef.current.pending);
    },
  };
}

/// Owns the OpenBrowser setup actions in a ref so the boot ensure line and
/// each install kind keep their own spinner, notice, and failure: a reply for
/// an older request never clears a newer spinner, a manual install supersedes
/// the boot ensure, and a failure keeps the exact payload Try again replays.
function useOpenBrowserSetupController() {
  const stateRef = useRef<OpenBrowserSetupState>(INITIAL_OPEN_BROWSER_SETUP);
  const [state, setState] = useState<OpenBrowserSetupState>(
    INITIAL_OPEN_BROWSER_SETUP,
  );
  function commit(next: OpenBrowserSetupState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    beginEnsure() {
      const next = beginOpenBrowserEnsure(stateRef.current);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    cancelEnsure(requestId: number) {
      commit(cancelOpenBrowserEnsure(stateRef.current, requestId));
    },
    ensureSettled(requestId: number, notice: OpenBrowserNotice) {
      commit(openBrowserEnsureSettled(stateRef.current, requestId, notice));
    },
    beginStatus() {
      const next = beginOpenBrowserStatus(stateRef.current);
      commit(next.state);
      return next.requestId;
    },
    isStatusCurrent(requestId: number) {
      return isOpenBrowserStatusCurrent(stateRef.current, requestId);
    },
    checkFailed(message: string) {
      commit(openBrowserCheckFailed(stateRef.current, message));
    },
    beginInstall(payload: OpenBrowserInstallPayload) {
      const next = beginOpenBrowserInstall(stateRef.current, payload);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    installDone(
      kind: OpenBrowserInstallKind,
      requestId: number,
      notice: OpenBrowserNotice,
    ) {
      commit(openBrowserInstallDone(stateRef.current, kind, requestId, notice));
    },
    installFailed(
      kind: OpenBrowserInstallKind,
      requestId: number,
      message: string,
    ) {
      commit(openBrowserInstallFailed(stateRef.current, kind, requestId, message));
    },
    retry(kind: OpenBrowserInstallKind) {
      const next = retryOpenBrowserInstall(stateRef.current, kind);
      if (!next) return null;
      commit(next.state);
      return { requestId: next.requestId, payload: next.payload };
    },
    isEnsureCurrent(requestId: number) {
      return isOpenBrowserEnsureCurrent(stateRef.current, requestId);
    },
    isInstallCurrent(kind: OpenBrowserInstallKind, requestId: number) {
      return isOpenBrowserInstallCurrent(stateRef.current, kind, requestId);
    },
  };
}

/// Owns the Tasks page Start task actions in a ref so each task keeps its own
/// spinner and failure: a reply for an older start never clears a newer one,
/// and two tasks can start independently.
function useTaskStartController() {
  const stateRef = useRef<TaskStartState>(INITIAL_TASK_START);
  const [state, setState] = useState<TaskStartState>(INITIAL_TASK_START);
  function commit(next: TaskStartState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(key: string, target: TaskStart) {
      const next = beginTaskStart(stateRef.current, key, target);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    done(key: string, requestId: number) {
      commit(taskStartDone(stateRef.current, key, requestId));
    },
    fail(key: string, requestId: number, message: string) {
      commit(taskStartFailed(stateRef.current, key, requestId, message));
    },
    isCurrent(key: string, requestId: number) {
      return isTaskStartCurrent(stateRef.current, key, requestId);
    },
  };
}

/// Owns the Tasks page listing refreshes in a ref so each cwd keeps its own
/// spinner, report, and failure: a repeat Refresh for a busy cwd is dropped,
/// another cwd can start independently, and a stale reply changes nothing.
function useTasksRefreshController() {
  const stateRef = useRef<TasksRefreshState>(INITIAL_TASKS_REFRESH);
  const [state, setState] = useState<TasksRefreshState>(INITIAL_TASKS_REFRESH);
  function commit(next: TasksRefreshState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(key: string) {
      const next = beginTasksRefresh(stateRef.current, key);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    done(key: string, requestId: number, report: TaskReport) {
      commit(tasksRefreshDone(stateRef.current, key, requestId, report));
    },
    fail(key: string, requestId: number, message: string) {
      commit(tasksRefreshFailed(stateRef.current, key, requestId, message));
    },
    isCurrent(key: string, requestId: number) {
      return isTasksRefreshCurrent(stateRef.current, key, requestId);
    },
  };
}

/// Owns the local import scan (`local-import`) in a ref so a reply for an
/// older scan never clears a newer spinner or shows a stale error, a repeat
/// scan while one runs is dropped, and Try again replays the exact cwd.
function useLocalImportScanController() {
  const stateRef = useRef<LocalImportScanState>(INITIAL_LOCAL_IMPORT_SCAN);
  const [state, setState] = useState<LocalImportScanState>(
    INITIAL_LOCAL_IMPORT_SCAN,
  );
  const idleWaitersRef = useRef<Array<() => void>>([]);
  function commit(next: LocalImportScanState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
    if (next.pending === null && idleWaitersRef.current.length > 0) {
      const waiters = idleWaitersRef.current;
      idleWaitersRef.current = [];
      for (const wake of waiters) wake();
    }
  }
  return {
    state,
    request(cwd: string, afterPending: boolean) {
      const decision = requestLocalImportScan(
        stateRef.current,
        cwd,
        afterPending,
      );
      if (decision.kind === "start") commit(decision.state);
      return decision;
    },
    done(requestId: number) {
      commit(localImportScanDone(stateRef.current, requestId));
    },
    fail(requestId: number, message: string) {
      commit(localImportScanFailed(stateRef.current, requestId, message));
    },
    isCurrent(requestId: number) {
      return isLocalImportScanCurrent(stateRef.current, requestId);
    },
    clearFailure() {
      commit(clearLocalImportScanFailure(stateRef.current));
    },
    /// Resolves once no scan is in flight so a background rescan can start
    /// instead of being dropped by the scan that is already running.
    whenIdle() {
      if (stateRef.current.pending === null) return Promise.resolve();
      return new Promise<void>((resolve) => {
        idleWaitersRef.current.push(resolve);
      });
    },
  };
}

/// Owns the composer attachment staging batch in a ref so a pick or drop
/// while a batch is in flight is dropped, only the newest request id settles
/// it, and a late reply after a thread switch never adds a chip to the wrong
/// composer.
function useAttachmentStageController() {
  const stateRef = useRef<AttachmentStageState>(INITIAL_ATTACHMENT_STAGE);
  const [state, setState] = useState<AttachmentStageState>(
    INITIAL_ATTACHMENT_STAGE,
  );
  function commit(next: AttachmentStageState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(scope: string) {
      const next = beginAttachmentStage(stateRef.current, scope);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    done(requestId: number) {
      commit(attachmentStageDone(stateRef.current, requestId));
    },
    fail(requestId: number, message: string) {
      commit(attachmentStageFailed(stateRef.current, requestId, message));
    },
    isCurrent(requestId: number) {
      return isAttachmentStageCurrent(stateRef.current, requestId);
    },
    reset() {
      commit(resetAttachmentStage(stateRef.current));
    },
    busy() {
      return stateRef.current.pending !== null;
    },
  };
}

/// Owns the composer @ mention search in a ref so one session loads browser
/// tabs once, a query change drops the previous file results immediately, and
/// a late reply from a closed mention never paints the next one.
function useMentionSearchController() {
  const stateRef = useRef<MentionSearchState>(INITIAL_MENTION_SEARCH);
  const [state, setState] = useState<MentionSearchState>(INITIAL_MENTION_SEARCH);
  function commit(next: MentionSearchState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(session: MentionSearchSession) {
      const next = beginMentionSearch(stateRef.current, session);
      commit(next.state);
      return next.tabsRequestId;
    },
    updateQuery(query: string) {
      const next = updateMentionQuery(stateRef.current, query);
      commit(next.state);
      return next.filesRequestId;
    },
    retryTabs() {
      const next = retryMentionTabs(stateRef.current);
      commit(next.state);
      return next.requestId;
    },
    retryFiles() {
      const next = retryMentionFiles(stateRef.current);
      commit(next.state);
      return next.requestId;
    },
    tabsDone(requestId: number, tabs: TabInfo[]) {
      commit(mentionTabsDone(stateRef.current, requestId, tabs));
    },
    tabsFailed(requestId: number, message: string) {
      commit(mentionTabsFailed(stateRef.current, requestId, message));
    },
    filesDone(requestId: number, paths: string[]) {
      commit(mentionFilesDone(stateRef.current, requestId, paths));
    },
    filesFailed(requestId: number, message: string) {
      commit(mentionFilesFailed(stateRef.current, requestId, message));
    },
    reset() {
      commit(resetMentionSearch(stateRef.current));
    },
  };
}

/// Owns the Files panel reads (`list`, `search`, `grep`) in a ref so each
/// channel keeps its own spinner, failure, and replay query, and a stale or
/// other-scope reply never paints, clears a newer spinner, or shows an error.
/// Owns the git settings load and save in a ref so a reply for an older
/// request or another cwd never paints the form, clears a newer spinner, or
/// shows a saved notice, a repeat save is dropped, and Try again replays the
/// exact payload that failed.
function useGitSettingsController() {
  const stateRef = useRef<GitSettingsState>(INITIAL_GIT_SETTINGS);
  const [state, setState] = useState<GitSettingsState>(INITIAL_GIT_SETTINGS);
  function commit(next: GitSettingsState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    beginLoad(cwd: string) {
      const next = beginGitLoad(stateRef.current, cwd);
      if (!next) return null;
      commit(next.state);
      return next.requestId;
    },
    retryLoad() {
      const next = retryGitLoad(stateRef.current);
      if (!next) return null;
      commit(next.state);
      return next.requestId;
    },
    beginSave(cwd: string, payload: GitSettingsValues) {
      const next = beginGitSave(stateRef.current, cwd, payload);
      if (!next) return null;
      commit(next.state);
      return next.requestId;
    },
    retrySave() {
      const next = retryGitSave(stateRef.current);
      if (!next) return null;
      commit(next.state);
      return { requestId: next.requestId, payload: next.payload };
    },
    loadDone(requestId: number) {
      commit(gitLoadDone(stateRef.current, requestId));
    },
    loadUnavailable(requestId: number) {
      commit(gitLoadUnavailable(stateRef.current, requestId));
    },
    loadFailed(requestId: number, message: string) {
      commit(gitLoadFailed(stateRef.current, requestId, message));
    },
    saveDone(requestId: number) {
      commit(gitSaveDone(stateRef.current, requestId));
    },
    saveFailed(requestId: number, message: string) {
      commit(gitSaveFailed(stateRef.current, requestId, message));
    },
    edit() {
      commit(editGitSettings(stateRef.current));
    },
    reset() {
      commit(resetGitSettings(stateRef.current));
    },
    isCurrent(requestId: number) {
      return isGitRequestCurrent(stateRef.current, requestId);
    },
  };
}

/// Owns one keyed form save (Current project or Agent launch defaults) in a
/// ref so the saved notice, error, and replay payload belong to the key that
/// saved or failed, and a late reply never settles a newer save.
function useFormSaveController<T>() {
  const stateRef = useRef<FormSaveState<T>>(initialFormSave<T>());
  const [state, setState] = useState<FormSaveState<T>>(stateRef.current);
  function commit(next: FormSaveState<T>) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(key: string, payload: T) {
      const next = beginFormSave(stateRef.current, key, payload);
      if (!next) return null;
      commit(next.state);
      return next.requestId;
    },
    retry(key: string) {
      const failure = stateRef.current.failure;
      const clean = key.trim();
      if (failure === null || clean === "" || failure.key !== clean) return null;
      const next = retryFormSave(stateRef.current, key);
      if (!next) return null;
      commit(next.state);
      return { requestId: next.requestId, payload: failure.payload };
    },
    done(requestId: number) {
      commit(formSaveDone(stateRef.current, requestId));
    },
    fail(requestId: number, message: string) {
      commit(formSaveFailed(stateRef.current, requestId, message));
    },
    edit(key: string) {
      commit(editFormSave(stateRef.current, key));
    },
    reset() {
      commit(resetFormSave(stateRef.current));
    },
    isCurrent(requestId: number) {
      return isFormSaveCurrent(stateRef.current, requestId);
    },
  };
}

function useFilesPanelController() {
  const stateRef = useRef<FilesPanelState>(INITIAL_FILES_PANEL);
  const [state, setState] = useState<FilesPanelState>(INITIAL_FILES_PANEL);
  function commit(next: FilesPanelState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    beginList(scopeKey: string, force = false) {
      const next = beginFilesList(stateRef.current, scopeKey, force);
      if (!next) return null;
      commit(next.state);
      return next.request;
    },
    beginSearch(scopeKey: string, query: string) {
      const next = beginFilesSearch(stateRef.current, scopeKey, query);
      if (!next) return null;
      commit(next.state);
      return next.request;
    },
    beginGrep(scopeKey: string, query: string) {
      const next = beginFilesGrep(stateRef.current, scopeKey, query);
      if (!next) return null;
      commit(next.state);
      return next.request;
    },
    isCurrent(request: FilesRequest) {
      return isFilesRequestCurrent(stateRef.current, request);
    },
    listDone(request: FilesRequest, listing: FileListing) {
      commit(filesListDone(stateRef.current, request, listing));
    },
    listFailed(request: FilesRequest, message: string) {
      commit(filesListFailed(stateRef.current, request, message));
    },
    searchDone(request: FilesRequest, result: FileListing) {
      commit(filesSearchDone(stateRef.current, request, result));
    },
    searchFailed(request: FilesRequest, message: string) {
      commit(filesSearchFailed(stateRef.current, request, message));
    },
    grepDone(request: FilesRequest, result: GrepListing) {
      commit(filesGrepDone(stateRef.current, request, result));
    },
    grepFailed(request: FilesRequest, message: string) {
      commit(filesGrepFailed(stateRef.current, request, message));
    },
    clearFailure(channel: FilesChannel) {
      commit(clearFilesFailure(stateRef.current, channel));
    },
    clearSearch() {
      commit(clearFilesSearch(stateRef.current));
    },
    reset() {
      commit(resetFilesPanel(stateRef.current));
    },
  };
}

/// Owns the queue Clear, Remove, and Save actions in a ref so each queued row
/// keeps its own spinner and failure: a reply for an older action never clears
/// a newer one, and two rows can act independently.
function useQueueActionController() {
  const stateRef = useRef<QueueActionState>(INITIAL_QUEUE_ACTION);
  const [state, setState] = useState<QueueActionState>(INITIAL_QUEUE_ACTION);
  function commit(next: QueueActionState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(key: string, action: QueueAction) {
      const next = beginQueueAction(stateRef.current, key, action);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    done(key: string, requestId: number) {
      commit(queueActionDone(stateRef.current, key, requestId));
    },
    fail(key: string, requestId: number, action: QueueAction, message: string) {
      commit(queueActionFailed(stateRef.current, key, requestId, action, message));
    },
    isCurrent(key: string, requestId: number) {
      return isQueueActionCurrent(stateRef.current, key, requestId);
    },
  };
}

/// Owns the Changes panel review notes actions (add, delete, send) in a ref so
/// every note keeps its own spinner, delete failure, and Try again.
function useReviewActionController() {
  const stateRef = useRef<ReviewActionState>(INITIAL_REVIEW_ACTION);
  const [state, setState] = useState<ReviewActionState>(INITIAL_REVIEW_ACTION);
  function commit(next: ReviewActionState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(key: string, kind: ReviewActionKind) {
      const next = beginReviewAction(stateRef.current, key, kind);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    done(key: string, requestId: number, notice?: string) {
      commit(reviewActionDone(stateRef.current, key, requestId, notice));
    },
    fail(
      key: string,
      requestId: number,
      kind: ReviewActionKind,
      message: string,
      noteId: number | null = null,
    ) {
      commit(
        reviewActionFailed(stateRef.current, key, requestId, kind, message, noteId),
      );
    },
    isCurrent(key: string, requestId: number) {
      return isReviewActionCurrent(stateRef.current, key, requestId);
    },
    reset() {
      commit(INITIAL_REVIEW_ACTION);
    },
  };
}

/// Owns the Changes and Checks git workflow actions and their confirmation
/// forms in a ref so each action keeps its own form, spinner, failure, and
/// notice.
function useGitActionController() {
  const stateRef = useRef<GitActionState>(INITIAL_GIT_ACTION);
  const [state, setState] = useState<GitActionState>(INITIAL_GIT_ACTION);
  function commit(next: GitActionState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    open(kind: GitActionKind) {
      commit(openGitAction(stateRef.current, kind));
    },
    close(kind: GitActionKind) {
      commit(closeGitAction(stateRef.current, kind));
    },
    edit(kind: GitActionKind) {
      commit(editGitAction(stateRef.current, kind));
    },
    begin(payload: GitActionPayload) {
      const next = beginGitAction(stateRef.current, payload);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    done(kind: GitActionKind, requestId: number, notice: GitActionNotice) {
      commit(gitActionDone(stateRef.current, kind, requestId, notice));
    },
    fail(kind: GitActionKind, requestId: number, message: string) {
      commit(gitActionFailed(stateRef.current, kind, requestId, message));
    },
    isCurrent(kind: GitActionKind, requestId: number) {
      return isGitActionCurrent(stateRef.current, kind, requestId);
    },
    retryPayload(kind: GitActionKind) {
      return gitActionRetryPayload(stateRef.current, kind);
    },
    clearTransportErrors(isTransport: (message: string) => boolean) {
      commit(clearGitActionTransportErrors(stateRef.current, isTransport));
    },
    reset() {
      commit(INITIAL_GIT_ACTION);
    },
  };
}

/// Owns the Changes panel checkpoint diff requests in a ref so every turn
/// keeps its own spinner, loaded diff, and Try again.
function useCheckpointDiffController() {
  const stateRef = useRef<CheckpointDiffState>(INITIAL_CHECKPOINT_DIFF);
  const [state, setState] = useState<CheckpointDiffState>(INITIAL_CHECKPOINT_DIFF);
  function commit(next: CheckpointDiffState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(turn: number) {
      const next = beginCheckpointDiff(stateRef.current, turn);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    done(turn: number, requestId: number, diff: CheckpointDiff) {
      commit(checkpointDiffDone(stateRef.current, turn, requestId, diff));
    },
    fail(turn: number, requestId: number, message: string) {
      commit(checkpointDiffFailed(stateRef.current, turn, requestId, message));
    },
    isCurrent(turn: number, requestId: number) {
      return isCheckpointDiffCurrent(stateRef.current, turn, requestId);
    },
    clearTransportErrors(isTransport: (message: string) => boolean) {
      commit(clearCheckpointDiffTransportErrors(stateRef.current, isTransport));
    },
    reset() {
      commit(resetCheckpointDiff(stateRef.current));
    },
  };
}

/// Owns the workspace quick command runs in a ref so every saved command
/// keeps its own spinner, failure, and Try again.
function useQuickCommandController() {
  const stateRef = useRef<QuickCommandState>(INITIAL_QUICK_COMMAND);
  const [state, setState] = useState<QuickCommandState>(INITIAL_QUICK_COMMAND);
  function commit(next: QuickCommandState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(id: string, command: string) {
      const next = beginQuickCommand(stateRef.current, id, command);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    done(id: string, requestId: number) {
      commit(quickCommandDone(stateRef.current, id, requestId));
    },
    fail(id: string, requestId: number, command: string, message: string) {
      commit(quickCommandFailed(stateRef.current, id, requestId, command, message));
    },
    isCurrent(id: string, requestId: number) {
      return isQuickCommandCurrent(stateRef.current, id, requestId);
    },
  };
}

/// Owns the Skills & MCP bulk MCP actions and their confirmation forms in a
/// ref so each action keeps its own form, spinner, failure, and notice.
function useMcpActionController() {
  const stateRef = useRef<McpActionState>(INITIAL_MCP_ACTION);
  const [state, setState] = useState<McpActionState>(INITIAL_MCP_ACTION);
  function commit(next: McpActionState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    open(kind: McpActionKind) {
      commit(openMcpAction(stateRef.current, kind));
    },
    close(kind: McpActionKind) {
      commit(closeMcpAction(stateRef.current, kind));
    },
    clearNotice(kind: McpActionKind) {
      commit(clearMcpActionNotice(stateRef.current, kind));
    },
    begin(kind: McpActionKind, harnesses: McpSyncHarnessId[]) {
      const next = beginMcpAction(stateRef.current, kind, harnesses);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    done(kind: McpActionKind, requestId: number, notice: McpActionNotice) {
      commit(mcpActionDone(stateRef.current, kind, requestId, notice));
    },
    fail(
      kind: McpActionKind,
      requestId: number,
      message: string,
      harnesses: McpSyncHarnessId[],
    ) {
      commit(mcpActionFailed(stateRef.current, kind, requestId, message, harnesses));
    },
  };
}

/// Owns the Skills & MCP publish actions and per-skill confirmation forms in a
/// ref so each skill keeps its own spinner, form, failure, and notice.
function useSkillPublishController() {
  const stateRef = useRef<SkillPublishState>(INITIAL_SKILL_PUBLISH);
  const [state, setState] = useState<SkillPublishState>(INITIAL_SKILL_PUBLISH);
  function commit(next: SkillPublishState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    open(key: string, target: string) {
      commit(openSkillPublish(stateRef.current, key, target));
    },
    setTarget(key: string, target: string) {
      commit(setSkillPublishTarget(stateRef.current, key, target));
    },
    setReplace(key: string, replace: boolean) {
      commit(setSkillPublishReplace(stateRef.current, key, replace));
    },
    close(key: string) {
      commit(closeSkillPublish(stateRef.current, key));
    },
    begin(key: string, payload: SkillPublishPayload) {
      const next = beginSkillPublish(stateRef.current, key, payload);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    done(key: string, requestId: number, notice: string) {
      commit(skillPublishDone(stateRef.current, key, requestId, notice));
    },
    fail(key: string, requestId: number, message: string) {
      commit(skillPublishFailed(stateRef.current, key, requestId, message));
    },
    isCurrent(key: string, requestId: number) {
      return isSkillPublishCurrent(stateRef.current, key, requestId);
    },
  };
}

/// One row or page level schedule failure with a single Try again button, so a
/// failed action stays on the control that failed instead of a global banner.
function ScheduleError({
  message,
  onRetry,
  scheduleId,
}: {
  message: string;
  onRetry: () => void;
  scheduleId?: string;
}) {
  return (
    <div
      className="session-error automations__error"
      role="alert"
      {...(scheduleId === undefined
        ? { "data-schedule-page-error": "" }
        : { "data-schedule-action-error": scheduleId })}
    >
      <span>{message}</span>
      <button
        type="button"
        className="session-error__retry"
        data-action="retry-schedule-action"
        onClick={onRetry}
      >
        Try again
      </button>
    </div>
  );
}

/// One plain inline error for a Browser tabs control with Try again that
/// replays the exact failed payload.
function TabActionError({
  actionKey,
  message,
  onRetry,
}: {
  actionKey: string;
  message: string | null;
  onRetry: () => void;
}) {
  if (!message) return null;
  return (
    <div
      className="session-error tab-action-error"
      role="alert"
      data-tab-action-error={actionKey}
    >
      <span>{transportDetailMessage(message)}</span>
      <button
        type="button"
        className="session-error__retry"
        data-action="retry-tab-action"
        data-tab-action-retry={actionKey}
        onClick={onRetry}
      >
        Try again
      </button>
    </div>
  );
}

/// Owns the open preview's edit, save, and delete phases in a ref so a save or
/// delete reply for another preview is dropped before it paints or closes.
function useFileEditorController() {
  const stateRef = useRef<FileEditorState>(INITIAL_FILE_EDITOR);
  const [state, setState] = useState<FileEditorState>(INITIAL_FILE_EDITOR);
  function commit(next: FileEditorState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    open(preview: FileEditorOpen) {
      commit(openFileEditor(stateRef.current, preview));
    },
    close() {
      commit(closeFileEditor(stateRef.current));
    },
    beginEdit() {
      commit(beginFileEdit(stateRef.current));
    },
    changeDraft(draft: string) {
      commit(updateFileDraft(stateRef.current, draft));
    },
    cancelEdit() {
      commit(cancelFileEdit(stateRef.current));
    },
    beginSave() {
      const next = beginFileSave(stateRef.current);
      if (!next) return null;
      commit(next.state);
      return next.request;
    },
    isSaveCurrent(request: FileSaveRequest) {
      return isFileSaveCurrent(stateRef.current, request);
    },
    saveDone(request: FileSaveRequest, text: string, sha256: string) {
      commit(fileSaveDone(stateRef.current, request, text, sha256));
    },
    saveFailed(request: FileSaveRequest, error: string) {
      commit(fileSaveFailed(stateRef.current, request, error));
    },
    promptDelete() {
      commit(promptFileDelete(stateRef.current));
    },
    cancelDelete() {
      commit(cancelFileDelete(stateRef.current));
    },
    confirmDelete() {
      const next = confirmFileDelete(stateRef.current);
      if (!next) return null;
      commit(next.state);
      return next.request;
    },
    isDeleteCurrent(request: FileDeleteRequest) {
      return isFileDeleteCurrent(stateRef.current, request);
    },
    deleteDone(request: FileDeleteRequest) {
      commit(fileDeleteDone(stateRef.current, request));
    },
    deleteFailed(request: FileDeleteRequest, error: string) {
      commit(fileDeleteFailed(stateRef.current, request, error));
    },
  };
}

/// Owns the New file form phase and sequence so a create reply for a closed
/// form cannot close a form the user reopened.
function useFileCreateController() {
  const stateRef = useRef<FileCreateState>(INITIAL_FILE_CREATE);
  const [state, setState] = useState<FileCreateState>(INITIAL_FILE_CREATE);
  function commit(next: FileCreateState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    open() {
      commit(openFileCreate(stateRef.current));
    },
    close() {
      commit(closeFileCreate(stateRef.current));
    },
    reset() {
      commit(resetFileCreate(stateRef.current));
    },
    changePath(path: string) {
      commit(updateFileCreatePath(stateRef.current, path));
    },
    begin() {
      const next = beginFileCreate(stateRef.current);
      if (!next) return null;
      commit(next.state);
      return next.request;
    },
    isCurrent(request: FileCreateRequest) {
      return isFileCreateCurrent(stateRef.current, request);
    },
    done(request: FileCreateRequest) {
      commit(fileCreateDone(stateRef.current, request));
    },
    failed(request: FileCreateRequest, error: string) {
      commit(fileCreateFailed(stateRef.current, request, error));
    },
  };
}

/// Owns the approvals and questions answer state in a ref so each interaction
/// keeps its own spinner, failure, and replay payload, and the roster refresh
/// keeps one request in flight per thread with at most one queued follow-up.
function useInteractionAnswerController() {
  const stateRef = useRef<InteractionAnswerState>(INITIAL_INTERACTION_ANSWER);
  const [state, setState] = useState<InteractionAnswerState>(INITIAL_INTERACTION_ANSWER);
  const rosterRef = useRef<InteractionRosterState>(INITIAL_INTERACTION_ROSTER);
  const rosterWaiters = useRef<
    Array<{
      threadId: string;
      afterSeq: number;
      resolve: (outcome: InteractionRosterOutcome) => void;
    }>
  >([]);
  function commit(next: InteractionAnswerState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(payload: InteractionAnswerPayload) {
      const next = beginInteractionAnswer(stateRef.current, payload);
      commit(next.state);
      return next.requestId;
    },
    isCurrent(key: string, requestId: number) {
      return isInteractionAnswerCurrent(stateRef.current, key, requestId);
    },
    done(key: string, requestId: number) {
      commit(interactionAnswerDone(stateRef.current, key, requestId));
    },
    fail(key: string, requestId: number, message: string) {
      commit(interactionAnswerFailed(stateRef.current, key, requestId, message));
    },
    clearFailure(key: string) {
      commit(clearInteractionAnswerFailure(stateRef.current, key));
    },
    prune(keys: readonly string[]) {
      commit(pruneInteractionAnswers(stateRef.current, keys));
    },
    reset() {
      commit(resetInteractionAnswers(stateRef.current));
    },
    beginRoster(threadId: string, waitForConfirmation: boolean) {
      const next = beginInteractionRoster(rosterRef.current, threadId);
      rosterRef.current = next.state;
      const noWait: Promise<InteractionRosterOutcome> | null = null;
      if (next.request) return { request: next.request, wait: noWait };
      if (!waitForConfirmation) return { request: null, wait: noWait };
      const afterSeq = rosterRef.current.pending?.requestId ?? rosterRef.current.seq;
      let resolveWaiter: (outcome: InteractionRosterOutcome) => void = () => {};
      const wait = new Promise<InteractionRosterOutcome>((resolve) => {
        resolveWaiter = resolve;
      });
      rosterWaiters.current.push({ threadId, afterSeq, resolve: resolveWaiter });
      return { request: null, wait };
    },
    isRosterCurrent(request: InteractionRosterRequest, currentThreadId: string | null) {
      return isInteractionRosterCurrent(rosterRef.current, request, currentThreadId);
    },
    finishRoster(request: InteractionRosterRequest) {
      const next = finishInteractionRoster(rosterRef.current, request);
      rosterRef.current = next.state;
      return next.next;
    },
    hasRosterWaiter(threadId: string) {
      return rosterWaiters.current.some((waiter) => waiter.threadId === threadId);
    },
    settleRoster(
      threadId: string,
      requestId: number,
      outcome: InteractionRosterOutcome,
    ) {
      const remaining: typeof rosterWaiters.current = [];
      for (const waiter of rosterWaiters.current) {
        if (waiter.threadId === threadId && waiter.afterSeq < requestId) {
          waiter.resolve(outcome);
        } else {
          remaining.push(waiter);
        }
      }
      rosterWaiters.current = remaining;
    },
    resetRoster() {
      const waiters = rosterWaiters.current;
      rosterWaiters.current = [];
      for (const waiter of waiters) waiter.resolve({ kind: "cancelled" });
      rosterRef.current = resetInteractionRoster(rosterRef.current);
    },
  };
}

/// Owns the composer turn controls (Steer, Interrupt, Retry turn, and the
/// permission switch) in a ref so each key keeps its own spinner and
/// replayable failure, only the newest request id settles, and a thread switch
/// drops every pending request and failure while keeping the request id
/// counter monotonic.
function useTurnControlController() {
  const stateRef = useRef<TurnControlState>(INITIAL_TURN_CONTROL);
  const [state, setState] = useState<TurnControlState>(INITIAL_TURN_CONTROL);
  function commit(next: TurnControlState) {
    if (next === stateRef.current) return;
    stateRef.current = next;
    setState(next);
  }
  return {
    state,
    begin(payload: TurnControlPayload) {
      const next = beginTurnControl(stateRef.current, payload);
      commit(next.state);
      return next.started ? next.requestId : null;
    },
    isCurrent(threadId: string, action: TurnControlAction, requestId: number) {
      return isTurnControlCurrent(stateRef.current, threadId, action, requestId);
    },
    done(threadId: string, action: TurnControlAction, requestId: number) {
      commit(turnControlDone(stateRef.current, threadId, action, requestId));
    },
    fail(
      threadId: string,
      action: TurnControlAction,
      requestId: number,
      message: string,
    ) {
      commit(
        turnControlFailed(stateRef.current, threadId, action, requestId, message),
      );
    },
    retry(threadId: string, action: TurnControlAction) {
      const next = retryTurnControl(stateRef.current, threadId, action);
      if (!next) return null;
      commit(next.state);
      return { requestId: next.requestId, payload: next.payload };
    },
    reset() {
      commit(resetTurnControl(stateRef.current));
    },
  };
}

type SteerPayload = Extract<TurnControlPayload, { kind: "steer" }>;
type InterruptPayload = Extract<TurnControlPayload, { kind: "interrupt" }>;
type RetryPayload = Extract<TurnControlPayload, { kind: "retry" }>;
type PermissionPayload = Extract<TurnControlPayload, { kind: "permission" }>;

type TurnControlErrorProps = {
  control: TurnControlAction;
  message: string;
  onRetry: () => void;
};

/// Plain inline failure beside the control that failed, so Try again replays
/// the exact request without reaching the workspace banner.
function TurnControlError({ control, message, onRetry }: TurnControlErrorProps) {
  const shown = transportDetailMessage(message);
  return (
    <div className="composer__retry" role="alert" data-turn-control-error={control}>
      <ExclamationTriangleIcon
        aria-hidden
        width={14}
        height={14}
        className="composer__retry-icon"
      />
      <span className="composer__retry-text" title={shown}>
        {shown}
      </span>
      <button
        type="button"
        data-action="retry-turn-control"
        data-control={control}
        onMouseDown={(event) => event.preventDefault()}
        onClick={onRetry}
      >
        Try again
      </button>
    </div>
  );
}

const LAUNCH_SAVE_KEY = "launch-defaults";

export function App() {
  const version = chrome.runtime.getManifest().version;
  const [hostHealth, dispatchHostHealth] = useReducer(
    reduceHostHealth,
    initialHostHealth,
  );
  const bridge = hostHealth.bridge;
  const [reconnecting, setReconnecting] = useState(false);
  const [helperChecking, setHelperChecking] = useState(false);
  const [bootNonce, setBootNonce] = useState(0);
  const helperRecoveredRef = useRef(false);
  const recoveredHostRef = useRef<HostStatusPayload | null>(null);
  const [hostInfo, setHostInfo] = useState<HostUpdateInfo>({
    version: null,
    protocol: null,
  });
  const [updateCheck, setUpdateCheck] = useState<UpdateCheckResult | null>(null);
  const updateAction = useUpdateActionController();
  const update = updateView(updateAction.state);
  const helperUpdate = hostUpdateState(hostInfo, updateCheck);
  const helperUpdateVisible =
    helperUpdate.kind !== "none" || update.notice !== null;
  const [harnesses, setHarnesses] = useState<Harness[]>([]);
  const [selected, setSelected] = useState("");
  const [models, setModels] = useState<string[]>([]);
  const [modelsLoading, setModelsLoading] = useState(false);
  const [model, setModel] = useState("");
  const [providerEfforts, setProviderEfforts] = useState<string[]>([]);
  const [modelEfforts, setModelEfforts] = useState<Record<string, string[]>>({});
  const [effort, setEffort] = useState("default");
  const [apiKey, setApiKey] = useState("");
  const apiKeyLatest = useRef("");
  const apiKeySave = useFormSaveController<ApiKeySavePayload>();
  const apiKeyInputRef = useRef<HTMLInputElement>(null);
  const [cwd, setCwd] = useState("");
  const [prompt, setPrompt] = useState("");
  const [attachments, setAttachments] = useState<PendingAttachment[]>([]);
  const attachmentStage = useAttachmentStageController();
  const attachStageFiles = useRef<{ scope: string; files: File[] } | null>(null);
  const attachInputRef = useRef<HTMLInputElement>(null);
  const [draftPermission, setDraftPermission] = useState("default");
  const [taskQuery, setTaskQuery] = useState("");
  const [taskNotice, setTaskNotice] = useState<string | null>(null);
  const tasksRefresh = useTasksRefreshController();
  const localImportScan = useLocalImportScanController();
  const [grantCeiling, setGrantCeiling] = useState("default");
  const goalAction = useGoalActionController();
  const turnControl = useTurnControlController();
  const scheduleActions = useScheduleActionController();
  const profileActions = useProfileActionController();
  const taskStarts = useTaskStartController();
  const skillPublishActions = useSkillPublishController();
  const [goalMenuOpen, setGoalMenuOpen] = useState(false);
  const [branchOpen, setBranchOpen] = useState(false);
  const [branchList, setBranchList] = useState<GitBranchList | null>(null);
  const branchListLoad = useListLoadController();
  const branchListView = listLoadView(branchListLoad.state);
  const branchListRetry = useRef<{ query: string; cwd: string }>({
    query: "",
    cwd: "",
  });
  const branchSwitch = useBranchSwitchController();
  const branchView = branchSwitchView(branchSwitch.state);
  const branchLoadedKey = useRef("");
  const [goalClock, setGoalClock] = useState(() => Date.now());
  const [composerExpanded, setComposerExpanded] = useState(false);
  const [sessionSettingsOpen, setSessionSettingsOpen] = useState(false);
  const [thread, setThread] = useState<Thread | null>(null);
  // The displayed thread and project cwd as of the latest render, updated
  // synchronously by openThread and resetThread so async callbacks and effects
  // address the panel that is on screen instead of a stale closure.
  const viewRef = useRef<{ threadId: string | null; cwd: string }>({
    threadId: thread?.id ?? null,
    cwd: (thread?.cwd ?? cwd).trim(),
  });
  viewRef.current = {
    threadId: thread?.id ?? null,
    cwd: (thread?.cwd ?? cwd).trim(),
  };
  function isCurrentPanelKey(key: string) {
    return key === panelLoadKey(viewRef.current.threadId, viewRef.current.cwd);
  }
  function isCurrentThreadTarget(threadId: string | null | undefined) {
    return (threadId ?? null) === (viewRef.current.threadId ?? null);
  }
  const [messages, setMessages] = useState<Message[]>([]);
  const transcriptLoad = useTranscriptLoadController();
  const transcriptView = transcriptLoadView(transcriptLoad.state);
  const [live, setLive] = useState("");
  const [liveReasoning, setLiveReasoning] = useState("");
  const [replyTargets, setReplyTargets] = useState<Record<string, ReplyTarget>>({});
  const [replyAnnouncement, setReplyAnnouncement] = useState("");
  const replyScope = thread?.id ?? "new";
  const replyTarget = replyTargets[replyScope] ?? null;
  const replyAvailable =
    replyTarget !== null &&
    (!replyTarget.messageId ||
      messages.some((entry) => String(entry.id) === replyTarget.messageId));
  // One owner for the turn poll lifecycle: the model state lives in a ref
  // and the two booleans below are its UI projection, so the spinner and the
  // loop can never disagree after a timeout, a settle, or a thread switch.
  const turnPollRef = useRef<TurnPollState>(INITIAL_TURN_POLL);
  const [turnPollUi, setTurnPollUi] = useState<{
    polling: boolean;
    turnRunning: boolean;
  }>({ polling: false, turnRunning: false });
  const polling = turnPollUi.polling;
  const turnRunning = turnPollUi.turnRunning;
  const [transcriptGeneration, setTranscriptGeneration] = useState(0);
  const [turnStartedAt, setTurnStartedAt] = useState<string | null>(null);
  const [turnClock, setTurnClock] = useState(() => Date.now());
  const composerSend = useComposerSendController();
  const [turnNotice, setTurnNotice] = useState<string | null>(null);
  const [queue, setQueue] = useState<QueueEntry[]>([]);
  const [retryable, setRetryable] = useState<RetryableTurn[]>([]);
  const [sessions, setSessions] = useState<SessionSummary[]>([]);
  const sessionLoad = useSessionLoadController();
  const sessionsView = sessionLoadView(sessionLoad.state);
  const [agentQuery, setAgentQuery] = useState("");
  const [sideThread, setSideThread] = useState<ThreadSummary | null>(null);
  const [workerRunId, setWorkerRunId] = useState<string | null>(null);
  const [dismissedWorkerIds, setDismissedWorkerIds] = useState<string[]>([]);
  const [sideMessages, setSideMessages] = useState<Message[]>([]);
  const sideChat = useSideChatController();
  const sideView = sideChatView(sideChat.state);
  const [approvals, setApprovals] = useState<Approval[]>([]);
  const [questions, setQuestions] = useState<QuestionRequest[]>([]);
  const [answers, setAnswers] = useState<Record<string, Record<string, QuestionDraft>>>({});
  const interactionAnswer = useInteractionAnswerController();
  const seenInteractions = useRef<Set<string>>(new Set());
  const [subagents, setSubagents] = useState<Subagent[]>([]);
  const [runs, setRuns] = useState<OrchestrationRun[]>([]);
  const [auditEvents, setAuditEvents] = useState<AuditEvent[]>([]);
  const activityLoad = usePanelLoadController();
  const [latestDiff, setLatestDiff] = useState<LatestDiff | null>(null);
  const [checkpoints, setCheckpoints] = useState<Checkpoint[]>([]);
  const checkpointDiffActions = useCheckpointDiffController();
  const [reviewNotes, setReviewNotes] = useState<ReviewNote[]>([]);
  const reviewActions = useReviewActionController();
  const reviewSend = reviewActionRow(reviewActions.state, REVIEW_PAGE_KEY);
  const changesLoad = usePanelLoadController();
  const [checksReport, setChecksReport] = useState<GitChecksReport | null>(null);
  const checksLoad = usePanelLoadController();
  const [commitMessage, setCommitMessage] = useState("");
  const [commitMode, setCommitMode] = useState<"all" | "staged">("all");
  const gitActions = useGitActionController();
  const commitView = gitActionView(gitActions.state, "commit");
  const pushView = gitActionView(gitActions.state, "push");
  const prCreateView = gitActionView(gitActions.state, "pr-create");
  const prReviewView = gitActionView(gitActions.state, "pr-review");
  const prMergeView = gitActionView(gitActions.state, "pr-merge");
  const commitNotice = gitActionNoticeText(commitView);
  const pushNotice = gitActionNoticeText(pushView);
  const prCreateResult =
    prCreateView.notice?.kind === "pr" ? prCreateView.notice.result : null;
  const prReviewNotice = gitActionNoticeText(prReviewView);
  const prMergeNotice = gitActionNoticeText(prMergeView);
  const [gitWorkflowStatus, setGitWorkflowStatus] = useState<GitWorkflowStatus | null>(null);
  const gitWorkflowLoad = usePanelLoadController();
  const [pushRemote, setPushRemote] = useState("origin");
  const [prTitle, setPrTitle] = useState("");
  const [prReviewAction, setPrReviewAction] = useState<GitPrReviewAction>("approve");
  const [prReviewBody, setPrReviewBody] = useState("");
  const [prMergeMethod, setPrMergeMethod] = useState<GitPrMergeMethod>("squash");
  const [editingQueueId, setEditingQueueId] = useState<number | null>(null);
  const [editingQueueText, setEditingQueueText] = useState("");
  const queueActions = useQueueActionController();
  const quickCommandActions = useQuickCommandController();
  const threadArchive = useThreadArchiveController();
  const [fileQuery, setFileQuery] = useState("");
  const [collapsedFolders, setCollapsedFolders] = useState<string[]>([]);
  const [grepQuery, setGrepQuery] = useState("");
  const filesPanel = useFilesPanelController();
  const [filePreview, setFilePreview] = useState<FilePreview | null>(null);
  const [fileOpening, setFileOpening] = useState<string | null>(null);
  const [fileOpenError, setFileOpenError] = useState<{
    path: string;
    message: string;
  } | null>(null);
  const fileOpenSeq = useRef(0);
  const mcpAction = useMcpActionController();
  const fileEdit = useFileEditorController();
  const fileCreate = useFileCreateController();
  const fileEditor = fileEditorView(fileEdit.state);
  const newFile = fileCreateView(fileCreate.state);
  const mcpSync = mcpActionView(mcpAction.state, "sync");
  const mcpRestore = mcpActionView(mcpAction.state, "restore");
  const [promptCursor, setPromptCursor] = useState(0);
  const mentionSearch = useMentionSearchController();
  const [mentionIndex, setMentionIndex] = useState(0);
  const [mentionDismissedAt, setMentionDismissedAt] = useState<number | null>(null);
  const [skillMentionIndex, setSkillMentionIndex] = useState(0);
  const [skillMentionDismissedAt, setSkillMentionDismissedAt] = useState<number | null>(
    null,
  );
  const [composerDragActive, setComposerDragActive] = useState(false);
  const composerDragDepth = useRef(0);
  const promptRef = useRef<HTMLTextAreaElement | null>(null);
  const [voice, setVoice] = useState<VoiceInputState>(INITIAL_VOICE_INPUT);
  const voiceRef = useRef<VoiceInputState>(INITIAL_VOICE_INPUT);
  const voiceCaptureRef = useRef<VoiceCapture | null>(null);
  const [voiceClock, setVoiceClock] = useState(0);
  const pendingPromptCaret = useRef<{ text: string; cursor: number } | null>(null);
  const [promptCaretTicket, setPromptCaretTicket] = useState(0);
  const [usage, setUsage] = useState<UsageReport | null>(null);
  const usageLoad = usePanelLoadController();
  const [hostUsage, setHostUsage] = useState<HostUsage | null>(null);
  const [worktrees, setWorktrees] = useState<Worktree[]>([]);
  const worktreesLoad = usePanelLoadController();
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  // The New thread draft slot the composer edits: "new", or an unsent row
  // opened from the sidebar. A New thread is not one thread, so edits and
  // Send write to the slot the user opened.
  const newDraftSlotRef = useRef(NEW_THREAD_DRAFT_KEY);
  const [pinnedThreads, setPinnedThreads] = useState<string[]>([]);
  const [findOpen, setFindOpen] = useState(false);
  const [findQuery, setFindQuery] = useState("");
  const [toolGroupsExpanded, setToolGroupsExpanded] = useState(false);
  const [toolGroupOverrides, setToolGroupOverrides] = useState<Record<string, boolean>>({});
  const [quickCommands, setQuickCommands] = useState<
    { id: string; label: string; command: string }[]
  >([]);
  const [theme, setTheme] = useState("dark");
  const [accent, setAccent] = useState("#6c9ef8");
  const [customColors, setCustomColors] = useState(false);
  const [themeBg, setThemeBg] = useState("#ffffff");
  const [themeText, setThemeText] = useState("#000000");
  const [notificationsEnabled, setNotificationsEnabled] = useState(true);
  const [defaultCwd, setDefaultCwd] = useState("");
  const [projectInput, setProjectInput] = useState("");
  const [projectChoice, setProjectChoice] = useState<ProjectChoice | null>(null);
  const [projectPreviewError, setProjectPreviewError] = useState<string | null>(null);
  const [projectChoiceChecking, setProjectChoiceChecking] = useState(false);
  const chooserActions = useChooserActionController();
  const chooserAction = chooserActionView(chooserActions.state);
  const [defaultCwdPicking, setDefaultCwdPicking] = useState(false);
  const [defaultCwdPickError, setDefaultCwdPickError] = useState<string | null>(null);
  const [chooserGate, setChooserGate] = useState<ChooserGateState>(initialChooserGate);
  const chooserGateRef = useRef<ChooserGateState>(initialChooserGate);
  const [projectList, setProjectList] = useState<ProjectListRow[]>([]);
  const projectListLoad = useListLoadController({
    ...INITIAL_LIST_LOAD,
    phase: "loading",
  });
  const projectListView = listLoadView(projectListLoad.state);
  const projectListLoading = projectListView.busy;

  /// Chooser requests capture the gate epoch when they start; a timeout from
  /// an older epoch is stale and never locks the chooser again.
  function applyChooserGate(event: ChooserGateEvent) {
    const next = reduceChooserGate(chooserGateRef.current, event);
    if (next === chooserGateRef.current) return next;
    chooserGateRef.current = next;
    setChooserGate(next);
    return next;
  }
  const [projectSettings, setProjectSettings] = useState<
    Record<string, ProjectSettings>
  >({});
  const [launchDefaults, setLaunchDefaults] = useState<LaunchDefaults>({
    harness: "",
    model: "",
    effort: "",
  });
  const [launchForm, setLaunchForm] = useState<LaunchDefaults>({
    harness: "",
    model: "",
    effort: "",
  });
  const [gitForm, setGitForm] = useState({
    name: "",
    email: "",
    default_branch: "",
  });
  const gitSettings = useGitSettingsController();
  const launchSave = useFormSaveController<LaunchDefaults>();
  const [profileCatalog, setProfileCatalog] = useState<ProfileCatalog | null>(
    null,
  );
  const [profilesLoading, setProfilesLoading] = useState(true);
  const profileRefreshSeq = useRef(0);
  const [profileForms, setProfileForms] = useState<Record<string, string>>({});
  const [profileMessage, setProfileMessage] = useState<string | null>(null);
  const [providerOnboardingDismissed, setProviderOnboardingDismissed] = useState(false);
  const [tourStep, setTourStep] = useState<number | null>(null);
  const [tourDone, setTourDone] = useState(false);
  const [projectForm, setProjectForm] = useState<ProjectSettings>({
    name: "",
    model: "",
    effort: "",
  });
  const projectSave = useFormSaveController<ProjectSettings>();
  const [expandedRun, setExpandedRun] = useState<string | null>(null);
  const [selectedSubagent, setSelectedSubagent] = useState<Subagent | null>(null);
  const subagentRequestSeq = useRef(0);
  const [quickLabel, setQuickLabel] = useState("");
  const [quickCommand, setQuickCommand] = useState("");
  const [terminalOpen, setTerminalOpen] = useState(false);
  const [tabs, setTabs] = useState<TabInfo[]>([]);
  const [tabActivity, setTabActivity] = useState<TabActivityEntry[]>([]);
  const tabList = useListLoadController();
  const tabListView = listLoadView(tabList.state);
  const tabActions = useTabActionController();
  const [tabGroups, setTabGroups] = useState<TabGroupInfo[]>([]);
  const [tabWindows, setTabWindows] = useState<TabWindowInfo[]>([]);
  const [tabGroupsAvailable, setTabGroupsAvailable] = useState(false);
  const [tabQuery, setTabQuery] = useState("");
  const [tabNotice, setTabNotice] = useState<string | null>(null);
  const [grants, setGrants] = useState<string[]>([]);
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [openUrlValue, setOpenUrlValue] = useState("");
  const [pendingClose, setPendingClose] = useState<number | null>(null);
  const [pendingCloseOrigin, setPendingCloseOrigin] = useState<string | null>(null);
  const [selectedTabs, setSelectedTabs] = useState<number[]>([]);
  const [pendingCloseSelected, setPendingCloseSelected] = useState(false);
  const [pendingGroupCreate, setPendingGroupCreate] = useState<{
    tabIds: number[];
    name: string;
    color: TabGroupColor;
  } | null>(null);
  const [pendingGroupRename, setPendingGroupRename] = useState<{
    groupId: number;
    value: string;
  } | null>(null);
  const [pendingCloseGroup, setPendingCloseGroup] = useState<{ groupId: number } | null>(
    null,
  );
  const [pendingRename, setPendingRename] = useState<{ id: number; value: string } | null>(
    null,
  );
  const [pendingNavigate, setPendingNavigate] = useState<{
    id: number;
    value: string;
  } | null>(null);
  const [lastAction, setLastAction] = useState<{
    id: string;
    kind: TabActionKind;
    label: string;
  } | null>(null);
  const [sessionsGranted, setSessionsGranted] = useState(false);
  const [localImport, setLocalImport] = useState<LocalImportReport | null>(null);
  const [skillsQuery, setSkillsQuery] = useState("");
  const [mcpSyncTargets, setMcpSyncTargets] = useState<McpSyncHarnessId[]>(() =>
    defaultMcpSyncHarnesses(),
  );
  const [mcpRestoreTargets, setMcpRestoreTargets] = useState<McpSyncHarnessId[]>(() =>
    defaultMcpSyncHarnesses(),
  );
  const [skillTargets, setSkillTargets] = useState<SkillTarget[]>([]);
  const skillTargetsLoad = useListLoadController();
  const skillTargetsView = listLoadView(skillTargetsLoad.state);
  const remoteAccess = useRemoteAccessController();
  const remoteAccessPanel = remoteAccessView(remoteAccess.state);
  const [schedules, setSchedules] = useState<ScheduleRow[]>([]);
  const [schedulesLoaded, setSchedulesLoaded] = useState(false);
  const [scheduleQuery, setScheduleQuery] = useState("");
  const [automationTab, setAutomationTab] = useState<"automations" | "runs">(
    "automations",
  );
  const [allScheduleRuns, setAllScheduleRuns] = useState<ScheduleRun[]>([]);
  const [allRunsLoaded, setAllRunsLoaded] = useState(false);
  const [scheduleForm, setScheduleForm] = useState<ScheduleForm>({
    thread: "",
    cron: "",
    prompt: "",
  });
  const [scheduleNotice, setScheduleNotice] = useState<string | null>(null);
  const [pendingScheduleDelete, setPendingScheduleDelete] = useState<string | null>(null);
  const [scheduleRuns, setScheduleRuns] = useState<Record<string, ScheduleRun[]>>({});
  const [scheduleRunOpen, setScheduleRunOpen] = useState<string | null>(null);
  const [threads, setThreads] = useState<ThreadSummary[]>([]);
  const threadsLoad = useListLoadController();
  const threadsView = listLoadView(threadsLoad.state);
  const threadDelete = useThreadDeleteController();
  const threadDeleteDisplay = threadDeleteView(threadDelete.state);
  const [followState, setFollowState] = useState<FollowState>(INITIAL_FOLLOW);
  const [needsYouOffscreen, setNeedsYouOffscreen] = useState(false);
  const [threadQuery, setThreadQuery] = useState("");
  const [settledOpen, setSettledOpen] = useState(false);
  const [newThreadOpen, setNewThreadOpen] = useState(false);
  const [projectRootHint, setProjectRootHint] = useState("");
  const [hiddenProjects, setHiddenProjects] = useState<HiddenProject[]>([]);
  const [rightPanelOpen, setRightPanelOpen] = useState(false);
  const [rightPanelTab, setRightPanelTab] = useState<RightTab>("files");
  const [rightPanelWidth, setRightPanelWidth] = useState(480);
  const [rightPanelSlot, setRightPanelSlot] = useState<HTMLDivElement | null>(null);
  const [surfaceLauncherOpen, setSurfaceLauncherOpen] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [paletteQuery, setPaletteQuery] = useState("");
  const [paletteFiles, setPaletteFiles] = useState<string[]>([]);
  const [paletteGrep, setPaletteGrep] = useState<GrepMatch[]>([]);
  const [paletteSearching, setPaletteSearching] = useState(false);
  const [sidebarOpen, setSidebarOpen] = useState(false);
  const [workspaceOpen, setWorkspaceOpen] = useState(() => {
    try {
      return sessionStorage.getItem("batonWorkspaceOpen") === "1";
    } catch {
      return false;
    }
  });
  const [workspaceSection, setWorkspaceSection] =
    useState<WorkspaceSection>("threads");
  const [sidebarWidth, setSidebarWidth] = useState(280);
  const [railHidden, setRailHidden] = useState<string[]>(() => defaultRailHidden());
  const [collapsedProjects, setCollapsedProjects] = useState<string[]>([]);
  const [railAutoHide, setRailAutoHide] = useState(false);
  const [railMenuOpen, setRailMenuOpen] = useState(false);
  const [railMenuPosition, setRailMenuPosition] = useState<{
    left: number;
    top: number;
  } | null>(null);
  const railCustomizeRef = useRef<HTMLDivElement>(null);
  const railMenuRef = useRef<HTMLDivElement>(null);
  const [openBrowser, setOpenBrowser] = useState<OpenBrowserStatus | null>(null);
  const [openBrowserTarget, setOpenBrowserTarget] = useState("claude");
  const openBrowserSetup = useOpenBrowserSetupController();
  const openBrowserButtons = useRef<
    Record<OpenBrowserInstallKind, HTMLButtonElement | null>
  >({ cli: null, mcp: null, skills: null });
  const openBrowserRetry = useRef<OpenBrowserInstallKind | null>(null);
  const [browserError, setBrowserError] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const rightTabListRef = useRef<HTMLDivElement>(null);
  const workerRun = runs.find((run) => run.id === workerRunId) ?? null;
  const rightTabs = [
    ...RIGHT_TABS,
    ...(sideThread
      ? [{ id: "side" as const, label: sideThread.title || "Side chat", badge: "S" }]
      : []),
    ...(workerRun ? [{ id: "worker" as const, label: "Workers", badge: "W" }] : []),
  ];
  const threadPanelKey = panelLoadKey(thread?.id, "");
  const cwdPanelKey = panelLoadKey(thread?.id, (thread?.cwd ?? cwd).trim());
  const changesView = panelLoadView(changesLoad.state, threadPanelKey);
  const usageView = panelLoadView(usageLoad.state, threadPanelKey);
  const worktreesView = panelLoadView(worktreesLoad.state, threadPanelKey);
  const activityView = panelLoadView(activityLoad.state, threadPanelKey);
  const checksView = panelLoadView(checksLoad.state, cwdPanelKey);
  const gitWorkflowView = panelLoadView(gitWorkflowLoad.state, cwdPanelKey);
  const checksTabTone = checksView.ready ? overallChecksTone(checksReport?.checks) : null;

  function setViewTarget(threadId: string | null, targetCwd: string) {
    viewRef.current = { threadId, cwd: targetCwd.trim() };
  }

  /// Drops every thread-scoped panel payload before a thread switch so no
  /// consumer outside the panel (composer branch, diff stats, worker dock,
  /// checks tab dot) can read the previous thread's data while the next load
  /// is still in flight.
  function resetPanelData() {
    changesLoad.reset();
    checksLoad.reset();
    gitWorkflowLoad.reset();
    usageLoad.reset();
    worktreesLoad.reset();
    activityLoad.reset();
    setLatestDiff(null);
    setCheckpoints([]);
    checkpointDiffActions.reset();
    setReviewNotes([]);
    reviewActions.reset();
    setChecksReport(null);
    setGitWorkflowStatus(null);
    setUsage(null);
    setWorktrees([]);
    setAuditEvents([]);
    gitActions.reset();
    setApprovals([]);
    setQuestions([]);
    setAnswers({});
    interactionAnswer.reset();
    interactionAnswer.resetRoster();
    turnControl.reset();
  }
  const cursor = useRef(0);
  const interactionSignature = useRef("");
  const harnessSelections = useRef<Record<string, HarnessSelection>>({});
  const harnessLoad = useRef(0);
  const draining = useRef(false);
  const drainGraceUntil = useRef(0);
  const rejectionSeq = useRef(0);
  const pendingSubmit = useRef<{ threadId: string; text: string } | null>(null);
  const promptLatest = useRef("");
  const searchRef = useRef<HTMLInputElement>(null);
  const paletteReturnFocus = useRef<HTMLElement | null>(null);
  const threadDeleteReturnFocus = useRef<HTMLElement | null>(null);
  const followRef = useRef<FollowState>(INITIAL_FOLLOW);
  const scrollAnchorRef = useRef<ScrollAnchor | null>(null);
  const scrollGuardUntil = useRef(0);
  const replySeq = useRef(0);
  const replyClaims = useRef<ReplyClaimState>(INITIAL_REPLY_CLAIMS);
  const replyAnnounceTimer = useRef<number | null>(null);
  const replyLandingTimer = useRef<number | null>(null);
  useEffect(
    () => () => {
      if (replyAnnounceTimer.current !== null) window.clearTimeout(replyAnnounceTimer.current);
      if (replyLandingTimer.current !== null) window.clearTimeout(replyLandingTimer.current);
    },
    [],
  );

  function applyFollow(event: FollowEvent) {
    const next = reduceFollow(followRef.current, event);
    if (next.following) scrollAnchorRef.current = null;
    if (next === followRef.current) return next;
    followRef.current = next;
    setFollowState(next);
    return next;
  }

  function documentScrollMetrics(): ScrollMetrics {
    return {
      scrollTop: window.scrollY,
      viewportHeight: window.innerHeight,
      scrollHeight: Math.max(
        document.documentElement.scrollHeight,
        document.body.scrollHeight,
      ),
    };
  }

  function transcriptAnchorRows(): HTMLElement[] {
    const root = document.querySelector<HTMLElement>(".transcript");
    if (!root) return [];
    return Array.from(root.children).filter(
      (child): child is HTMLElement =>
        child instanceof HTMLElement && Boolean(child.dataset.anchorKey),
    );
  }

  function readTranscriptAnchor(): ScrollAnchor | null {
    if (!transcriptVisibleRef.current || followRef.current.following) return null;
    const rows = transcriptAnchorRows()
      .map((row) => {
        const rect = row.getBoundingClientRect();
        return {
          key: row.dataset.anchorKey ?? "",
          top: rect.top,
          bottom: rect.bottom,
          height: rect.height,
        };
      })
      .filter((row) => row.key !== "" && row.height > 0);
    return firstVisibleAnchor(rows, window.scrollY);
  }

  function captureScrollAnchor() {
    if (followRef.current.following || !transcriptVisibleRef.current) return;
    scrollAnchorRef.current = readTranscriptAnchor();
  }

  function restoreScrollAnchor() {
    const anchor = scrollAnchorRef.current;
    if (!anchor || followRef.current.following || !transcriptVisibleRef.current) {
      return;
    }
    // A poll can re-render while a smooth scroll is in flight; re-read the
    // moved window instead of cancelling it, so a stale anchor cannot disable
    // later layout restores.
    if (anchorStaleForScroll(anchor, window.scrollY)) {
      scrollAnchorRef.current = readTranscriptAnchor();
      return;
    }
    const row = transcriptAnchorRows().find(
      (child) => child.dataset.anchorKey === anchor.key,
    );
    if (!row) {
      scrollAnchorRef.current = readTranscriptAnchor();
      return;
    }
    const delta = anchorDelta(anchor, row.getBoundingClientRect().top);
    if (Math.abs(delta) < 0.5) return;
    window.scrollBy(0, delta);
    // The restore moved the window; keep the anchor current for the next
    // reflow before the scroll event refreshes it.
    scrollAnchorRef.current = { ...anchor, scrollTop: window.scrollY };
  }

  function scrollToTranscriptEnd(behavior: ScrollBehavior = "auto") {
    const metrics = documentScrollMetrics();
    const top = scrollEndTop(metrics);
    if (Math.abs(metrics.scrollTop - top) <= 1) return;
    if (behavior === "smooth") {
      scrollGuardUntil.current = performance.now() + 700;
    }
    window.scrollTo({ top, behavior });
  }

  // Every render decision and deferred request reads one explicit surface
  // phase (boot, helper, chooser, onboarding, workspace) from `surfaceModel`.
  const surface = workspaceSurface({
    booted: hostHealth.booted,
    bridge: bridge.kind,
    helperMissing: bridge.kind === "unavailable" && bridge.helperMissing,
    workspaceOpen,
    hasThread: thread !== null,
    hasMessages: messages.length > 0,
    workspaceSection,
    providerOnboardingDismissed,
    tourActive: tourStep !== null,
  });
  const {
    bootPending: hostBootPending,
    helperVisible,
    chooseProjectView,
    firstRunLanding,
    minimalShell,
    transcriptVisible,
    workspaceReady,
  } = surface;
  const selectedHarness = harnesses.find((entry) => entry.id === selected);
  const firstRunReady =
    firstRunLanding &&
    selectedHarness !== undefined &&
    harnessReady(selectedHarness, profileCatalog);
  // The setup card names the first ready harness, so keep the selected harness
  // first to match the harness the composer sends to.
  const providerSetupHarnesses = selectedHarness
    ? [
        selectedHarness,
        ...harnesses.filter((entry) => entry.id !== selectedHarness.id),
      ]
    : harnesses;
  const shellPanelOpen =
    rightPanelOpen && !minimalShell && !firstRunLanding;
  const transcriptVisibleRef = useRef(transcriptVisible);
  useEffect(() => {
    transcriptVisibleRef.current = transcriptVisible;
  }, [transcriptVisible]);
  // A row action reply decides whether to clear the workspace from the thread
  // on screen at reply time, never from the thread the click started on.
  const activeThreadIdRef = useRef<string | null>(null);
  useEffect(() => {
    activeThreadIdRef.current = thread?.id ?? null;
  }, [thread?.id]);
  // A profile switch reply updates the composer only when the harness it
  // switched is still the one selected at reply time.
  const selectedRef = useRef(selected);
  useEffect(() => {
    selectedRef.current = selected;
  }, [selected]);

  // The API key field belongs to the harness it was typed for: switching the
  // harness drops the draft so a key pasted for one provider can never be
  // saved to another.
  useEffect(() => {
    apiKeyLatest.current = "";
    setApiKey("");
  }, [selected]);

  // A thread switch follows the end again, and entering the transcript
  // resumes the end when follow was on.
  useEffect(() => {
    const next = applyFollow({ type: "thread", threadId: thread?.id ?? null });
    if (transcriptVisible && next.following) scrollToTranscriptEnd("auto");
    if (transcriptVisible && !next.following) {
      scrollAnchorRef.current = readTranscriptAnchor();
    }
  }, [thread?.id, transcriptVisible]);

  useEffect(() => {
    if (!transcriptVisible) return;
    const onScroll = () => {
      if (performance.now() < scrollGuardUntil.current) return;
      const next = applyFollow({
        type: "user-scroll",
        metrics: documentScrollMetrics(),
      });
      if (next.following) scrollAnchorRef.current = null;
      else scrollAnchorRef.current = readTranscriptAnchor();
    };
    const releaseGuard = () => {
      scrollGuardUntil.current = 0;
    };
    const releaseScrollbarGuard = (event: Event) => {
      const target = event.target as Node | null;
      if (target === document.documentElement || target === document.body) {
        scrollGuardUntil.current = 0;
      }
    };
    const onResize = () => {
      if (followRef.current.following) {
        scrollToTranscriptEnd("auto");
        scrollAnchorRef.current = null;
        return;
      }
      const next = applyFollow({
        type: "user-scroll",
        metrics: documentScrollMetrics(),
      });
      if (next.following) {
        scrollAnchorRef.current = null;
        return;
      }
      // Reflow moves rows before this event fires, so keep the anchor saved
      // before the resize and restore it instead of recording the new offset.
      scrollAnchorRef.current ??= readTranscriptAnchor();
      restoreScrollAnchor();
    };
    window.addEventListener("scroll", onScroll, { passive: true });
    window.addEventListener("wheel", releaseGuard, { passive: true });
    window.addEventListener("touchstart", releaseGuard, { passive: true });
    window.addEventListener("pointerdown", releaseScrollbarGuard, { passive: true });
    window.addEventListener("keydown", releaseGuard);
    window.addEventListener("resize", onResize);
    return () => {
      window.removeEventListener("scroll", onScroll);
      window.removeEventListener("wheel", releaseGuard);
      window.removeEventListener("touchstart", releaseGuard);
      window.removeEventListener("pointerdown", releaseScrollbarGuard);
      window.removeEventListener("keydown", releaseGuard);
      window.removeEventListener("resize", onResize);
    };
  }, [transcriptVisible]);

  useEffect(() => {
    if (!transcriptVisible || typeof ResizeObserver === "undefined") return;
    let initial = true;
    const observer = new ResizeObserver(() => {
      if (initial) {
        initial = false;
        return;
      }
      // A body resize is layout, not transcript output, so it only keeps a
      // following reader at the end and anchors a paused reader to the first
      // visible row; content updates raise the pill.
      if (followRef.current.following) scrollToTranscriptEnd("auto");
      else restoreScrollAnchor();
    });
    observer.observe(document.body);
    const transcript = document.querySelector<HTMLElement>(".transcript");
    if (transcript) observer.observe(transcript);
    return () => observer.disconnect();
  }, [transcriptVisible]);

  // New output keeps the end in view while following. Otherwise the pill
  // remembers output that arrived off screen, even while another section is
  // open, so returning to the transcript still offers the jump.
  useEffect(() => {
    if (!followRef.current.following) {
      applyFollow({ type: "content" });
      return;
    }
    if (transcriptVisibleRef.current) scrollToTranscriptEnd("auto");
  }, [messages, live, liveReasoning]);

  // Keep the first visible transcript row at the same viewport offset when
  // content above it changes while follow is paused. Native scroll anchoring
  // is disabled so the app owns this behavior across browsers.
  useLayoutEffect(() => {
    if (!transcriptVisible || followRef.current.following) return;
    restoreScrollAnchor();
  }, [
    approvals,
    questions,
    messages,
    subagents,
    findQuery,
    live,
    liveReasoning,
    toolGroupsExpanded,
    toolGroupOverrides,
    rightPanelOpen,
    sidebarOpen,
    transcriptVisible,
  ]);

  const needsYou = firstNeedsYou(approvals, questions);
  const needsYouKey = needsYou ? `${needsYou.kind}:${needsYou.id}` : "";

  // A new pending ask is new off-screen content too, but key it on the ask
  // identity so a poll that re-reads the same list cannot snap a fresh scroll
  // back to the end.
  useEffect(() => {
    if (needsYouKey === "" || followRef.current.following) return;
    applyFollow({ type: "content" });
  }, [needsYouKey]);

  // The pill is only for an offscreen interaction card. Wide layouts keep the
  // cards fixed in view, while inline layouts raise it when the reader has
  // scrolled away from an approval or question.
  useLayoutEffect(() => {
    if (!transcriptVisible || needsYouKey === "") {
      setNeedsYouOffscreen(false);
      return;
    }
    const read = () => {
      const cards = Array.from(
        document.querySelectorAll<HTMLElement>("[data-approvals], [data-questions]"),
      );
      if (cards.length === 0) {
        setNeedsYouOffscreen(false);
        return;
      }
      const boxes = cards.map((card) => {
        const rect = card.getBoundingClientRect();
        return { top: rect.top, bottom: rect.bottom };
      });
      setNeedsYouOffscreen(!anyInteractionVisible(boxes, window.innerHeight));
    };
    read();
    window.addEventListener("scroll", read, { passive: true });
    window.addEventListener("resize", read);
    const observer =
      typeof ResizeObserver === "undefined" ? null : new ResizeObserver(read);
    if (observer) {
      observer.observe(document.body);
      for (const card of document.querySelectorAll<HTMLElement>(
        "[data-approvals], [data-questions]",
      )) {
        observer.observe(card);
      }
    }
    return () => {
      window.removeEventListener("scroll", read);
      window.removeEventListener("resize", read);
      observer?.disconnect();
    };
  }, [transcriptVisible, needsYouKey, rightPanelOpen]);

  function jumpToNeedsYou(ask: NeedsYouAsk) {
    const card = document.querySelector<HTMLElement>(
      ask.kind === "approval" ? "[data-approvals]" : "[data-questions]",
    );
    if (!card) return;
    const reducedMotion =
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    // A capped option button can be disabled, and a disabled control cannot
    // take focus; keep the focus target on a control that can receive it.
    const control = card.querySelector<HTMLElement>(
      ask.kind === "approval"
        ? '[data-action="approval-choice"]:not(:disabled)'
        : '[data-action="question-option"]:not(:disabled), [data-action="question-custom"]:not(:disabled)',
    );
    // A tall question section can leave its first choice above the viewport
    // when the whole section is centered.
    (control ?? card).scrollIntoView({
      block: "center",
      behavior: followScrollBehavior(reducedMotion),
    });
    control?.focus({ preventScroll: true });
    setNeedsYouOffscreen(false);
  }
  const tourReturnFocus = useRef<HTMLElement | null>(null);
  const retryFirst = retryable[0];
  const hiddenProjectSet = new Set(hiddenProjects.map((entry) => entry.cwd));
  const projectLabelFor = (cwd: string) =>
    projectSettings[cwd]?.name?.trim() || workspaceName(cwd);
  const sidebarProjectLabels = projectDisplayLabels(
    Array.from(
      new Set([
        ...projectList.map((entry) => entry.root),
        ...threads.map(threadProjectRoot),
        ...hiddenProjects.map((entry) => entry.cwd),
      ]),
    ).map((cwd) => ({ cwd, label: projectLabelFor(cwd) })),
  );
  const sidebarProjectLabelFor = (cwd: string) =>
    sidebarProjectLabels.get(cwd) ?? projectLabelFor(cwd);
  const hiddenProjectViews = sortHiddenProjects(
    hiddenProjects,
    sidebarProjectLabelFor,
  ).map((entry) => ({
    cwd: entry.cwd,
    label: sidebarProjectLabelFor(entry.cwd),
  }));
  const openBrowserState = !openBrowser
    ? "checking"
    : openBrowser.cli.installed &&
        openBrowser.mcp.every(
          (entry) => entry.target === "claude_project" || entry.configured,
        )
      ? "ready"
      : "pending";
  const openBrowserView = openBrowserSetupView(openBrowserSetup.state);
  useEffect(() => {
    const kind = openBrowserRetry.current;
    if (kind === null) return;
    if (openBrowserSetup.state.pending[kind]) return;
    openBrowserRetry.current = null;
    if (document.activeElement === document.body) {
      openBrowserButtons.current[kind]?.focus();
    }
  }, [openBrowserSetup.state]);
  const chooserLock = chooserGateLock(chooserGate, bridge);
  const chooserLocked = chooserLock.locked;
  const chooserProbing = chooserGate.phase === "probing";
  const chooserRetrying =
    chooserProbing || reconnecting || bridge.kind === "connecting";
  const projectChoiceState = projectChoiceView(
    projectChoice,
    projectPreviewError,
    projectChoiceChecking,
    chooserLock.detail,
    chooserAction.error,
  );
  const workspaceTitle = chooseProjectView
    ? "Baton"
    : thread?.title?.trim() || "New thread";
  const activeProviderProfiles = profileCatalog?.providers.find(
    (entry) => entry.id === selected,
  );
  const activeProfile =
    activeProviderProfiles?.active ?? selectedHarness?.profile ?? "default";
  const selectedProfiles: HarnessProfile[] =
    activeProviderProfiles?.profiles && activeProviderProfiles.profiles.length > 0
      ? activeProviderProfiles.profiles
      : selectedHarness
        ? [
            {
              name: activeProfile,
              active: true,
              status: "ready",
              cooldown_until: null,
              mode: selectedHarness.auth.mode,
              description: selectedHarness.auth.description,
              model: selectedHarness.model ?? "",
              codex_profile: null,
              api_key_present: selectedHarness.auth.api_key_present,
            },
          ]
        : [];
  const efforts = effortsForModel(model, providerEfforts, modelEfforts);
  const effortSupported = selectedHarness?.effort.supported ?? true;
  const authNotice = harnessAuthNotice(selectedHarness, activeProviderProfiles);
  const activeCwd = (thread?.cwd ?? cwd).trim();
  const activeProjectRoot = projectSettingsRoot({
    threadRoot: thread ? threadProjectRoot(thread) : "",
    hint: projectRootHint,
    cwd: activeCwd,
  });
  const taskCwd = (
    activeCwd ||
    (threads.find((entry) => !entry.archived)
      ? threadProjectRoot(threads.find((entry) => !entry.archived)!)
      : "") ||
    ""
  ).trim();
  const tasksView = tasksRefreshView(tasksRefresh.state, taskCwd);
  const localImportView = localImportScanView(localImportScan.state);
  const attachView = attachmentStageView(attachmentStage.state);
  const activeProjectSettings = projectSettings[activeProjectRoot];
  const projectLabel =
    activeProjectSettings?.name?.trim() || workspaceName(activeProjectRoot);
  const projectMark = projectInitials(projectLabel);
  const activeWorktree =
    worktrees.find((entry) => entry.path === activeCwd) ??
    worktrees.find((entry) => entry.path === thread?.cwd);
  const branchLabel =
    activeWorktree?.branch ?? (activeWorktree?.detached ? "detached HEAD" : "");
  const composerBranchState = branchList
    ? branchList.is_repo
      ? branchList.current
        ? { branch: branchList.current, detached: false }
        : branchList.detached
          ? { branch: "detached HEAD", detached: true }
          : null
      : null
    : activeWorktree?.branch
      ? { branch: activeWorktree.branch, detached: false }
      : activeWorktree?.detached
        ? { branch: "detached HEAD", detached: true }
        : null;
  const changeStats = diffStats(latestDiff?.diff ?? null);
  const providerLabel = selectedHarness?.name ?? thread?.provider ?? "Harness";
  const configuredHarnessCount = localImport
    ? localImport.settings.filter((settings) => settings.configured).length
    : 0;
  const hasLocalImport = Boolean(
    localImport &&
      (localImport.sessions_found > 0 ||
        localImport.mcp_servers_found > 0 ||
        localImport.skills_found > 0 ||
        localImport.diagnostics.length > 0 ||
        configuredHarnessCount > 0),
  );
  const localImportSummary = localImport
    ? localImport.sessions_found > 0
      ? countLabel(localImport.sessions_found, "session")
      : localImport.skills_found > 0
        ? countLabel(localImport.skills_found, "skill")
        : localImport.mcp_servers_found > 0
          ? countLabel(localImport.mcp_servers_found, "MCP server")
          : countLabel(
              configuredHarnessCount,
              "configured harness",
              "configured harnesses",
            )
    : "";
  const localCounts = localStateCounts(localImport);
  const visibleSkills = filterLocalSkills(localImport?.skills ?? [], skillsQuery);
  const visibleMcpServers = filterMcpServers(
    localImport?.mcp_servers ?? [],
    skillsQuery,
  );
  const visibleHarnessConfigs = filterHarnessConfigs(
    localImport?.settings ?? [],
    skillsQuery,
  );
  const schedulePage = scheduleActionRow(scheduleActions.state, SCHEDULE_PAGE_KEY);
  const queuePage = queueActionRow(queueActions.state, QUEUE_PAGE_KEY);
  const schedulePageBusy = schedulePage.busy;
  const filesScope = filesScopeKey(thread?.id, thread?.cwd ?? cwd);
  const filesView = filesPanelView(filesPanel.state, filesScope, {
    search: fileQuery,
    grep: grepQuery,
  });
  const scheduleStats = scheduleCounts(schedules);
  const visibleSchedules = filterSchedules(schedules, scheduleQuery);
  const scheduleFormError = validateScheduleForm(scheduleForm);
  const matchesSidebarFilter = (entry: ThreadSummary) => {
    if (hiddenProjectSet.has(threadProjectRoot(entry))) return false;
    const query = threadQuery.trim().toLowerCase();
    if (!query) return true;
    return [entry.title, entry.provider, entry.cwd].some((value) =>
      value.toLowerCase().includes(query),
    );
  };
  const visibleThreads = threads.filter(
    (entry) => !entry.archived && matchesSidebarFilter(entry),
  );
  const archivedThreads = threads.filter(
    (entry) => entry.archived && matchesSidebarFilter(entry),
  );
  const pinned = visibleThreads.filter((entry) => pinnedThreads.includes(entry.id));
  const unpinned = visibleThreads.filter((entry) => !pinnedThreads.includes(entry.id));
  const projectGroups = groupThreadsByProject(unpinned, sidebarProjectLabelFor);
  // Rows render pinned first, then each expanded project group, so arrow keys
  // step through exactly what is on screen.
  const orderedThreads = [
    ...pinned,
    ...projectGroups.flatMap((group) =>
      collapsedProjects.includes(group.cwd) ? [] : group.threads,
    ),
  ];
  const visibleIndex = new Map(orderedThreads.map((entry, index) => [entry.id, index]));
  const renderThreadRow = (
    entry: ThreadSummary,
    index: number,
    showProject = true,
  ) => {
    const entryProjectRoot = threadProjectRoot(entry);
    const entryProject =
      projectSettings[entryProjectRoot]?.name?.trim() ||
      workspaceName(entryProjectRoot);
    const worktreeLabel =
      entry.id === thread?.id && branchLabel
        ? branchLabel
        : entry.cwd !== entryProjectRoot
          ? workspaceName(entry.cwd)
          : "";
    const isPinned = pinnedThreads.includes(entry.id);
    const pendingApprovals = entry.pending_approvals ?? 0;
    const pendingQuestions = entry.pending_questions ?? 0;
    const archive = threadArchiveRow(threadArchive.state, entry.id);
    return (
      <li
        key={entry.id}
        className="thread-row-wrap"
        data-running={entry.running_turns > 0 ? "true" : "false"}
      >
        <button
          type="button"
          className="thread-row"
          data-thread-id={entry.id}
          data-thread-index={index}
          aria-current={thread?.id === entry.id ? "true" : undefined}
          onClick={() => openThread(entry)}
          onKeyDown={(event) => threadKey(event, index)}
        >
          <span className="thread-row__eyebrow">
            <span className="thread-row__eyebrow-main">
              {showProject ? (
                <>
                  <span className="project-mark" aria-hidden="true">
                    {projectInitials(entryProject)}
                  </span>
                  <span className="thread-row__project">{entryProject}</span>
                </>
              ) : null}
              {pendingApprovals + pendingQuestions > 0 ? (
                <span
                  className="thread-row__approval"
                  data-thread-approval
                  title={
                    pendingApprovals > 0
                      ? "Waiting for approval"
                      : "Waiting for an answer"
                  }
                >
                  <ExclamationTriangleIcon aria-hidden width={10} height={10} />
                  {pendingApprovals > 0 ? "Approval" : "Question"}
                </span>
              ) : null}
              {entry.running_turns > 0 ? (
                <span className="thread-row__state">
                  <span className="live-dot" aria-hidden="true" />
                  Running
                </span>
              ) : null}
              {entry.archived ? (
                <span className="thread-row__state">Archived</span>
              ) : null}
            </span>
            {entry.updated_at ? (
              <time className="thread-row__time" dateTime={entry.updated_at}>
                {formatRelativeTime(entry.updated_at)}
              </time>
            ) : null}
          </span>
          <span className="thread-row__title">{entry.title}</span>
          <span className="thread-row__meta">
            <span className="thread-row__provider">
              {entry.archived ? `${entry.provider}, archived` : entry.provider}
            </span>
            {worktreeLabel ? (
              <span className="thread-row__worktree" title={entry.cwd}>
                {worktreeLabel}
              </span>
            ) : null}
            {isPinned ? <span className="thread-row__pinned">Pinned</span> : null}
          </span>
        </button>
        <button
          type="button"
          className="thread-pin"
          data-action="pin-thread"
          data-thread-id={entry.id}
          aria-label={`${isPinned ? "Unpin" : "Pin"} ${entry.title}`}
          title={isPinned ? "Unpin thread" : "Pin thread"}
          onClick={() => togglePin(entry.id)}
        >
          <SewingPinIcon aria-hidden width={13} height={13} />
        </button>
        <button
          type="button"
          className="thread-archive"
          data-action={entry.archived ? "unarchive-thread" : "archive-thread"}
          data-thread-id={entry.id}
          aria-label={`${entry.archived ? "Unsettle" : "Settle"} ${entry.title}`}
          title={entry.archived ? "Move out of Settled" : "Settle thread"}
          disabled={archive.busy}
          aria-busy={archive.busy || undefined}
          onClick={() => void setThreadArchived(entry, !entry.archived)}
        >
          {archive.busy ? (
            <Spinner />
          ) : (
            <ArchiveIcon aria-hidden width={13} height={13} />
          )}
        </button>
        <ThreadRowMenu
          title={entry.title}
          onDelete={(opener) => openThreadDelete(entry, opener)}
        />
        {archive.error ? (
          <div
            className="session-error session-error--row"
            role="alert"
            data-thread-archive-error={entry.id}
          >
            <span>{transportDetailMessage(archive.error)}</span>
            <button
              type="button"
              className="session-error__retry"
              data-action="retry-thread-archive"
              data-thread-id={entry.id}
              onClick={() => void setThreadArchived(entry, !entry.archived)}
            >
              Try again
            </button>
          </div>
        ) : null}
      </li>
    );
  };

  useEffect(() => {
    const root = document.documentElement;
    if (theme === "system") {
      root.removeAttribute("data-theme");
      root.style.colorScheme = "";
    } else {
      root.dataset.theme = theme;
      root.style.colorScheme = theme;
    }
  }, [theme]);

  useEffect(() => {
    document.documentElement.style.setProperty("--accent", accent);
  }, [accent]);

  useEffect(() => {
    let active = true;
    try {
      void chrome.storage.session
        .get(TAB_ACTIVITY_STORAGE_KEY)
        .then(async (stored) => {
          if (!active) return;
          const parsed = parseStoredTabActivity(stored?.[TAB_ACTIVITY_STORAGE_KEY]);
          if (parsed.length === 0) return;
          // The page missed tab events while it was gone, so a stored
          // `loading` row is reconciled against Chrome before it paints.
          let tabs: chrome.tabs.Tab[] | null = null;
          try {
            tabs = await chrome.tabs.query({});
          } catch {
            tabs = null;
          }
          if (!active) return;
          const reconciled = tabs ? reconcileTabActivity(parsed, tabs) : parsed;
          // A row remembered while the query was in flight stays first and
          // the restored rows fill in behind it.
          setTabActivity((current) => mergeTabActivity(current, reconciled));
        })
        .catch(() => undefined);
    } catch {
      // Session storage is unavailable outside the extension runtime.
    }
    return () => {
      active = false;
    };
  }, []);

  useEffect(() => {
    let tabsApi: typeof chrome.tabs | undefined;
    try {
      tabsApi = chrome.tabs;
    } catch {
      tabsApi = undefined;
    }
    if (!tabsApi?.onUpdated || !tabsApi?.onRemoved) return;
    const onUpdated = (
      tabId: number,
      change: chrome.tabs.OnUpdatedInfo,
      tab: chrome.tabs.Tab,
    ) => {
      updateTabActivity((entries) =>
        applyTabUpdate(entries, tabId, {
          title: change.title ?? tab.title,
          url: change.url ?? tab.url ?? tab.pendingUrl,
          windowId: tab.windowId,
          status: change.status,
        }),
      );
    };
    const onRemoved = (tabId: number) => {
      updateTabActivity((entries) => markTabClosed(entries, tabId));
    };
    tabsApi.onUpdated.addListener(onUpdated);
    tabsApi.onRemoved.addListener(onRemoved);
    return () => {
      tabsApi.onUpdated.removeListener(onUpdated);
      tabsApi.onRemoved.removeListener(onRemoved);
    };
  }, []);

  useEffect(() => {
    const root = document.documentElement;
    if (customColors) {
      root.style.setProperty("--canvas", themeBg);
      root.style.setProperty("--canvas-text", themeText);
    } else {
      root.style.removeProperty("--canvas");
      root.style.removeProperty("--canvas-text");
    }
  }, [customColors, themeBg, themeText]);

  useEffect(() => {
    let active = true;
    let ensureRequestId: number | null = null;
    const load = async () => {
      try {
        projectListLoad.pending();
        const stored = await chrome.storage.local.get([
          "terminalOpen",
          "sessionSettingsOpen",
          "thread",
          "sidebarOpen",
          "sidebarWidth",
          "drafts",
          "quickCommands",
          "theme",
          "accent",
          "customColors",
          "themeBg",
          "themeText",
          "notificationsEnabled",
          "providerOnboardingDismissed",
          TOUR_DONE_KEY,
          "defaultCwd",
          "projectSettings",
          "launchDefaults",
          "harnessSelections",
          "pinnedThreads",
          "rightPanelOpen",
          "rightPanelTab",
          "rightPanelWidth",
          "railHidden",
          "railAutoHide",
          "hiddenProjects",
        ]);
        if (active) {
          setRailHidden(parseRailHidden(stored.railHidden));
          setHiddenProjects(parseHiddenProjects(stored.hiddenProjects));
          if (typeof stored.railAutoHide === "boolean") {
            setRailAutoHide(stored.railAutoHide);
          }
        }
        if (active && Array.isArray(stored.pinnedThreads)) {
          setPinnedThreads(
            stored.pinnedThreads.filter(
              (entry): entry is string => typeof entry === "string",
            ),
          );
        }
        if (active && typeof stored.theme === "string") setTheme(stored.theme);
        if (active && typeof stored.accent === "string") setAccent(stored.accent);
        if (active && stored.customColors === true) setCustomColors(true);
        if (active && typeof stored.themeBg === "string") setThemeBg(stored.themeBg);
        if (active && typeof stored.themeText === "string") {
          setThemeText(stored.themeText);
        }
        if (active && stored.notificationsEnabled === false) setNotificationsEnabled(false);
        if (active && stored.providerOnboardingDismissed === true) {
          setProviderOnboardingDismissed(true);
        }
        if (active && stored[TOUR_DONE_KEY] === true) setTourDone(true);
        const savedDefaultCwd = stored.defaultCwd;
        if (active && typeof savedDefaultCwd === "string") {
          setDefaultCwd(savedDefaultCwd);
          setCwd((current) => current || savedDefaultCwd);
        }
        if (active && stored.projectSettings) {
          setProjectSettings(parseProjectSettings(stored.projectSettings));
        }
        if (active && stored.launchDefaults) {
          setLaunchDefaults(parseLaunchDefaults(stored.launchDefaults));
        }
        const savedSelections = parseHarnessSelections(stored.harnessSelections);
        harnessSelections.current = savedSelections;
        if (active && stored.rightPanelOpen === true) setRightPanelOpen(true);
        if (
          active &&
          typeof stored.rightPanelTab === "string" &&
          RIGHT_TABS.some((tab) => tab.id === stored.rightPanelTab)
        ) {
          setRightPanelTab(stored.rightPanelTab as RightTab);
        }
        if (active && typeof stored.rightPanelWidth === "number") {
          setRightPanelWidth(clampRightWidth(stored.rightPanelWidth));
        }
        if (active && stored.drafts && typeof stored.drafts === "object") {
          setDrafts(stored.drafts as Record<string, string>);
        }
        if (active && Array.isArray(stored.quickCommands)) {
          setQuickCommands(
            stored.quickCommands.filter(
              (entry): entry is { id: string; label: string; command: string } =>
                Boolean(
                  entry &&
                    typeof entry.id === "string" &&
                    typeof entry.label === "string" &&
                    typeof entry.command === "string",
                ),
            ),
          );
        }
        if (active && stored.terminalOpen === true) setTerminalOpen(true);
        if (active && stored.sessionSettingsOpen === true) {
          setSessionSettingsOpen(true);
        }
        if (active) {
          if (typeof stored.sidebarOpen === "boolean") {
            setSidebarOpen(stored.sidebarOpen);
          } else if (window.matchMedia("(max-width: 800px)").matches) {
            setSidebarOpen(false);
          }
          if (typeof stored.sidebarWidth === "number") {
            setSidebarWidth(Math.min(480, Math.max(220, stored.sidebarWidth)));
          }
        }
        const savedThread = stored.thread as Thread | undefined;
        if (active && savedThread?.id) {
          setViewTarget(savedThread.id, savedThread.cwd ?? "");
          activeThreadIdRef.current = savedThread.id;
          setThread(savedThread);
          transcriptLoad.open(savedThread.id);
          startTurnPoll(false, false);
        }

        // Boot owns one readiness gate: no catalog, queue, project, or
        // OpenBrowser request runs until a real `status` reply proves the
        // host is awake. Helper recovery can hand off the reply it already
        // proved so the same transition does not probe twice.
        let hostStatus = recoveredHostRef.current;
        recoveredHostRef.current = null;
        let hostFailure = "";
        if (!hostStatus) {
          for (let attempt = 0; attempt < 12; attempt++) {
            try {
              hostStatus = await sendDirectRequest<HostStatusPayload>("status");
              break;
            } catch (caught) {
              hostFailure = String(caught);
              if (!shouldRetryBootProbe(hostFailure, attempt)) break;
              await new Promise((resolve) => setTimeout(resolve, 250));
            }
          }
        }
        if (!active) return;
        setHelperChecking(false);
        if (!hostStatus) {
          dispatchHostHealth({
            type: "boot-failed",
            detail: hostFailure || "no response",
          });
          setProfilesLoading(false);
          setModelsLoading(false);
          projectListLoad.reset();
          return;
        }

        dispatchHostHealth({ type: "boot-connected" });
        if (
          typeof hostStatus.permission_ceiling === "string" &&
          hostStatus.permission_ceiling
        ) {
          setGrantCeiling(hostStatus.permission_ceiling);
        }
        setHostUsage(parseHostUsage(hostStatus.usage));
        // The chooser's recent list starts before the slower harness catalog
        // and model requests, and always clears its own loading flag.
        loadRecentProjects({ isActive: () => active });
        void refreshThreads();
        void sendDirectRequest<HostPing>("ping")
          .then((ping) => {
            if (active) setHostInfo(parseHostPing(ping));
          })
          .catch(() => undefined);
        if (active) void refreshHelperUpdate();

        if (active && savedThread?.id) {
          void request<QueuePage>("queue", { thread: savedThread.id })
            .then((page) => {
              if (active) setQueue(page.queue);
            })
            .catch((caught) => {
              if (active && !isTransportError(String(caught))) {
                setError(String(caught));
              }
            });
          void refreshSubagents(savedThread.id);
        }

        void runLocalImportScan("", { afterPending: true });

        // OpenBrowser is optional and its installer can run for minutes. The
        // host runs it off the store lock, and it never blocks the chooser.
        const bootStatusId = openBrowserSetup.beginStatus();
        void request<OpenBrowserStatus>("openbrowser-status", {})
          .then((status) => {
            if (!active || !openBrowserSetup.isStatusCurrent(bootStatusId)) return;
            setOpenBrowser(status);
            const missing = status.mcp.some(
              (entry) => entry.target !== "claude_project" && !entry.configured,
            );
            if (status.cli.installed && !missing) return;
            const ensureId = openBrowserSetup.beginEnsure();
            if (ensureId === null) return;
            ensureRequestId = ensureId;
            void request<OpenBrowserEnsureResult>("openbrowser-ensure", {})
              .then((result) => {
                if (!active) return;
                // A manual install supersedes the boot ensure, so its late
                // snapshot, notice, and error are suppressed. The host still
                // performed its writes, so reconcile with a fresh status and
                // rescan the local inventory without clearing a kind failure.
                refreshOpenBrowserStatus();
                void runLocalImportScan("", { afterPending: true });
                if (!openBrowserSetup.isEnsureCurrent(ensureId)) return;
                setOpenBrowser((current) =>
                  current
                    ? mergeOpenBrowserEnsureStatus(
                        current,
                        result.status,
                        result.mcp.map((entry) => entry.target),
                      )
                    : result.status,
                );
                openBrowserSetup.ensureSettled(
                  ensureId,
                  openBrowserEnsureNotice(result),
                );
              })
              .catch((caught) => {
                if (!active || !openBrowserSetup.isEnsureCurrent(ensureId)) return;
                openBrowserSetup.ensureSettled(ensureId, {
                  tone: "error",
                  message: String(caught),
                });
              });
          })
          .catch((caught) => {
            if (active && openBrowserSetup.isStatusCurrent(bootStatusId)) {
              openBrowserSetup.checkFailed(String(caught));
            }
          });

        const [catalog, profiles] = await Promise.all([
          request<{ harnesses: Harness[] }>("harnesses").catch((caught) => {
            if (active) setError(String(caught));
            return null;
          }),
          request<ProfileCatalog>("profiles", {}).catch((caught) => {
            if (active) setError(String(caught));
            return null;
          }),
        ]);
        if (!active) return;
        if (catalog) setHarnesses(catalog.harnesses);
        if (profiles) applyProfiles(profiles);
        setProfilesLoading(false);
        if (catalog) {
          const initialHarness = pickInitialHarness(
            catalog.harnesses,
            profiles,
            savedThread?.provider,
          );
          if (initialHarness) {
            setSelected(initialHarness.id);
            const initialKey = composerSelectionKey(
              initialHarness.id,
              initialHarness.profile,
            );
            const remembered = savedSelections[initialKey];
            await loadHarness(
              initialHarness,
              {
                model: savedThread?.model ?? remembered?.model,
                effort: savedThread?.effort ?? remembered?.effort,
              },
              initialHarness.profile,
            );
          } else {
            setModelsLoading(false);
          }
        } else {
          setModelsLoading(false);
        }
        try {
          const origins = await listGrants();
          if (active) setGrants(origins);
        } catch {
          // Grant listing is not needed for the chooser or composer.
        }
        try {
          const sessions = await hasSessionsPermission();
          if (active) setSessionsGranted(sessions);
        } catch {
          // Session permission state is refreshed when the browser panel opens.
        }
      } catch (caught) {
        if (active) {
          setError(String(caught));
          setProfilesLoading(false);
          projectListLoad.reset();
        }
      }
    };
    void load();
    return () => {
      active = false;
      if (ensureRequestId !== null) {
        openBrowserSetup.cancelEnsure(ensureRequestId);
      }
    };
  }, [bootNonce]);

  useEffect(() => {
    if (chooseProjectView) return;
    chooserActions.reset();
  }, [chooseProjectView]);

  useEffect(() => {
    if (!chooseProjectView) return;
    setProjectPreviewError(null);
    if (chooserGate.phase !== "ready" || bridge.kind !== "connected") {
      setProjectChoiceChecking(false);
      return;
    }
    const input = projectInput.trim();
    if (!input) {
      setProjectChoice(null);
      setProjectChoiceChecking(false);
      return;
    }
    let active = true;
    const epoch = chooserGateRef.current.epoch;
    setProjectChoice(null);
    setProjectChoiceChecking(true);
    const timer = window.setTimeout(() => {
      void request<ProjectChoice>("project-choice", { input })
        .then((choice) => {
          if (!active) return;
          setProjectChoice(choice);
          setProjectPreviewError(null);
        })
        .catch((caught) => {
          if (!active) return;
          setProjectChoice(null);
          const detail = String(caught);
          if (isTransportError(detail)) {
            applyChooserGate({ type: "chooser-failed", detail, epoch });
          } else {
            setProjectPreviewError(detail);
          }
        })
        .finally(() => {
          if (active) setProjectChoiceChecking(false);
        });
    }, 250);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [
    projectInput,
    chooseProjectView,
    chooserGate.phase,
    chooserGate.epoch,
    bridge.kind,
  ]);

  const pollThreadId = thread?.id;

  // Every mutation of the turn poll lifecycle goes through these helpers so
  // the model ref is the single owner and React only renders its projection.
  function applyTurnPoll(next: TurnPollState) {
    const previous = turnPollRef.current;
    if (next === previous) return;
    turnPollRef.current = next;
    if (
      previous.polling !== next.polling ||
      previous.turnRunning !== next.turnRunning
    ) {
      setTurnPollUi({ polling: next.polling, turnRunning: next.turnRunning });
    }
  }

  function dispatchTurnPoll(event: TurnPollEvent) {
    const transition = reduceTurnPoll(turnPollRef.current, event);
    applyTurnPoll(transition.state);
    return transition.effect;
  }

  function startTurnPoll(expectingTurn: boolean, turnRunning = expectingTurn) {
    applyTurnPoll(
      beginTurnPoll(turnPollRef.current, {
        now: Date.now(),
        expectingTurn,
        turnRunning,
      }),
    );
  }

  function refreshAfterTurn(threadId: string) {
    void refreshRetryable(threadId);
    void refreshChanges(threadId);
    void refreshUsage(threadId);
    void refreshWorktrees(threadId);
    void refreshSubagents(threadId);
  }

  useEffect(() => {
    if (!workspaceReady || !polling || !pollThreadId) return;
    let active = true;
    let timer = 0;
    const session = turnPollRef.current.epoch;
    // A loop that resumes after a pause (workspace remount, thread switch)
    // must not count the paused time against the "did not start" clock.
    dispatchTurnPoll({ type: "wake", now: Date.now() });
    const schedule = (delayMs: number) => {
      if (!active) return;
      timer = window.setTimeout(() => void tick(), delayMs);
    };

    const tick = async () => {
      if (!active || turnPollRef.current.epoch !== session) return;
      let page: MessagesPage;
      try {
        page = await request<MessagesPage>("messages", {
          thread: pollThreadId,
          after: cursor.current,
          limit: 200,
        });
      } catch (caught) {
        if (!active || turnPollRef.current.epoch !== session) return;
        const detail = String(caught);
        if (isTransportError(detail)) {
          // A timed-out poll is a transient transport failure: keep the turn,
          // the spinner, and the loop, and retry with bounded backoff.
          const effect = dispatchTurnPoll({
            type: "transport-error",
            now: Date.now(),
          });
          if (effect.type === "poll") schedule(effect.delayMs);
          return;
        }
        dispatchTurnPoll({ type: "host-error", now: Date.now() });
        transcriptLoad.failed(pollThreadId);
        setError(detail);
        return;
      }
      if (!active || turnPollRef.current.epoch !== session) return;
      transcriptLoad.loaded(pollThreadId);

      const rejection = freshTurnRejection(page.rejection, rejectionSeq.current);
      if (page.rejection && Number.isFinite(page.rejection.seq)) {
        rejectionSeq.current = Math.max(rejectionSeq.current, page.rejection.seq);
      }
      const hostRunning = page.running_turns > 0 || Boolean(page.live);
      const activity = page.messages.length > 0 || hostRunning;
      const pending = pendingSubmit.current;
      const pendingHere = pending?.threadId === pollThreadId;
      const now = Date.now();
      const effect = dispatchTurnPoll({
        type: "poll",
        now,
        hasMessages: page.messages.length > 0,
        hostRunning,
        rejection: Boolean(rejection),
        pendingSubmit: pendingHere,
        drainGrace: now < drainGraceUntil.current,
      });

      if (effect.type === "rejected") {
        pendingSubmit.current = null;
        setLive("");
        setLiveReasoning("");
        const pendingText = pending?.text ?? "";
        const restored = !promptLatest.current.trim() && pendingText !== "";
        if (restored) {
          promptLatest.current = pendingText;
          setPrompt(pendingText);
          setComposerExpanded(true);
          saveDraft(pollThreadId, pendingText);
        }
        setError(turnRejectionNotice(rejection!, restored));
        void refreshThreads();
        void refreshRetryable(pollThreadId);
        return;
      }

      if (activity && pendingHere) pendingSubmit.current = null;
      if (page.messages.length > 0) {
        setMessages((current) => [...current, ...page.messages]);
        cursor.current = page.cursor;
      }
      void refreshInteractions(pollThreadId);
      setLive(page.live?.text ?? "");
      setLiveReasoning(page.live?.reasoning ?? "");
      setTurnStartedAt(hostRunning ? (page.turn_started_at ?? null) : null);
      if (hostRunning) void refreshSubagents(pollThreadId);

      if (effect.type === "check-queue") {
        try {
          const queued = await request<QueuePage>("queue", { thread: pollThreadId });
          if (!active || turnPollRef.current.epoch !== session) return;
          setQueue(queued.queue);
          const outcome =
            queued.queue.length > 0
              ? await drainNext(pollThreadId)
              : ("idle" as const);
          if (!active || turnPollRef.current.epoch !== session) return;
          if (outcome === "drained") {
            setLive("");
            setLiveReasoning("");
          }
          if (outcome === "transport") {
            const retry = dispatchTurnPoll({
              type: "transport-error",
              now: Date.now(),
            });
            if (retry.type === "poll") schedule(retry.delayMs);
            return;
          }
          const settleEffect = dispatchTurnPoll({
            type: "settled",
            now: Date.now(),
            outcome,
          });
          if (settleEffect.type === "poll") {
            schedule(settleEffect.delayMs);
            return;
          }
          if (settleEffect.type === "refresh") {
            refreshAfterTurn(pollThreadId);
          }
          return;
        } catch (caught) {
          if (!active || turnPollRef.current.epoch !== session) return;
          const detail = String(caught);
          if (isTransportError(detail)) {
            const retry = dispatchTurnPoll({
              type: "transport-error",
              now: Date.now(),
            });
            if (retry.type === "poll") schedule(retry.delayMs);
            return;
          }
          dispatchTurnPoll({ type: "host-error", now: Date.now() });
          transcriptLoad.failed(pollThreadId);
          setError(detail);
          return;
        }
      }

      if (effect.type === "stalled") {
        setError("the turn did not start");
        return;
      }
      if (effect.type === "poll") {
        schedule(effect.delayMs);
        return;
      }
      // A rejected turn or an idle opened thread ends here; the model already
      // cleared polling and the spinner.
    };

    void tick();
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [workspaceReady, polling, pollThreadId, transcriptGeneration]);

  useEffect(() => {
    if (!turnRunning) return;
    setTurnClock(Date.now());
    const timer = window.setInterval(() => setTurnClock(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [turnRunning, turnStartedAt]);

  const goalActive = Boolean(thread?.goal) && goalStatusFromThread(thread) === "active";

  useEffect(() => {
    if (!goalActive) return;
    setGoalClock(Date.now());
    const timer = window.setInterval(() => setGoalClock(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [goalActive, thread?.goal_started_at]);

  // Another client or harness can pause, resume, or replace the goal while this
  // workspace sits idle. Reconcile on focus, visibility, returning to the
  // threads workspace, and a bounded interval so the banner stays honest.
  useEffect(() => {
    if (!workspaceReady || workspaceSection !== "threads" || !thread?.id) return;
    const refresh = () => {
      void refreshThreads();
    };
    const onVisibility = () => {
      if (document.visibilityState === "visible") refresh();
    };
    refresh();
    window.addEventListener("focus", refresh);
    document.addEventListener("visibilitychange", onVisibility);
    const timer = window.setInterval(refresh, 20000);
    return () => {
      window.removeEventListener("focus", refresh);
      document.removeEventListener("visibilitychange", onVisibility);
      window.clearInterval(timer);
    };
  }, [workspaceReady, workspaceSection, thread?.id]);

  useEffect(() => {
    promptLatest.current = prompt;
  }, [prompt]);

  useEffect(() => {
    if (voice.phase !== "recording") return;
    setVoiceClock(Date.now());
    const timer = window.setInterval(() => setVoiceClock(Date.now()), 500);
    return () => window.clearInterval(timer);
  }, [voice.phase]);

  // The caret placement for an insertion lands synchronously with the commit
  // that renders its text. A later animation frame could otherwise move the
  // selection while the user is already editing or selecting.
  useLayoutEffect(() => {
    const pending = pendingPromptCaret.current;
    if (pending === null) return;
    pendingPromptCaret.current = null;
    const textarea = promptRef.current;
    if (textarea === null || prompt !== pending.text) return;
    textarea.focus();
    textarea.setSelectionRange(pending.cursor, pending.cursor);
  }, [prompt, promptCaretTicket]);

  function placePromptCaret(text: string, cursor: number) {
    pendingPromptCaret.current = { text, cursor };
    setPromptCaretTicket((ticket) => ticket + 1);
  }

  useEffect(() => {
    if (!workspaceReady || workspaceSection !== "automations") return;
    if (automationTab === "runs" && !allRunsLoaded && !schedulePageBusy) {
      void refreshAllScheduleRuns();
    }
    if (!schedulesLoaded && !schedulePageBusy) {
      void refreshSchedules();
    }
    const defaultThread =
      thread?.id ?? threads.find((entry) => !entry.archived)?.id ?? "";
    if (!scheduleForm.thread && defaultThread) {
      setScheduleForm((current) => ({ ...current, thread: defaultThread }));
    }
  }, [
    workspaceReady,
    workspaceSection,
    schedulesLoaded,
    schedulePageBusy,
    automationTab,
    allRunsLoaded,
    thread?.id,
    threads,
    scheduleForm.thread,
  ]);

  useEffect(() => {
    if (!workspaceReady || workspaceSection !== "tasks" || !taskCwd) return;
    if (!tasksView.needsLoad) return;
    void refreshTasks();
  }, [workspaceReady, workspaceSection, taskCwd, tasksView.needsLoad]);

  useEffect(() => {
    if (!workspaceReady || workspaceSection !== "skills") return;
    if (skillTargetsLoad.state.phase !== "idle") return;
    void refreshSkillTargets();
  }, [workspaceReady, workspaceSection, skillTargetsLoad.state.phase]);

  useEffect(() => {
    if (workspaceSection !== "settings") {
      remoteAccess.reset();
      return;
    }
    if (!workspaceReady || remoteAccess.state.phase !== "idle") return;
    void refreshRemoteAccess();
  }, [workspaceReady, workspaceSection, remoteAccess.state.phase]);

  function applyProfiles(catalog: ProfileCatalog) {
    setProfileCatalog(catalog);
    const pending = profileActions.pendingKeys();
    setProfileForms((current) => {
      const next = Object.fromEntries(
        catalog.providers.map((provider) => [provider.id, provider.active]),
      );
      for (const key of pending) {
        const selectedProfile = current[key];
        if (selectedProfile !== undefined) next[key] = selectedProfile;
      }
      return next;
    });
  }

  async function refreshProfiles() {
    const seq = ++profileRefreshSeq.current;
    setProfilesLoading(true);
    try {
      const catalog = await request<ProfileCatalog>("profiles", {
        cwd: cwd || undefined,
      });
      if (seq !== profileRefreshSeq.current) return null;
      applyProfiles(catalog);
      return catalog;
    } catch {
      return null;
    } finally {
      if (seq === profileRefreshSeq.current) setProfilesLoading(false);
    }
  }

  function dismissProviderOnboarding() {
    setProviderOnboardingDismissed(true);
    void chrome.storage.local.set({ providerOnboardingDismissed: true });
  }

  function focusComposer() {
    requestAnimationFrame(() =>
      document.querySelector<HTMLTextAreaElement>('textarea[name="prompt"]')?.focus(),
    );
  }

  function startTour() {
    if (tourStep !== null) return;
    const active = document.activeElement;
    tourReturnFocus.current =
      active instanceof HTMLElement && active !== document.body && active !== document.documentElement
        ? active
        : null;
    setTourStep(0);
  }

  function closeTour() {
    setTourStep(null);
    setTourDone(true);
    void chrome.storage.local.set({ [TOUR_DONE_KEY]: true });
    const target = tourReturnFocus.current;
    tourReturnFocus.current = null;
    requestAnimationFrame(() => {
      if (target?.isConnected) target.focus();
      else document.querySelector<HTMLTextAreaElement>('textarea[name="prompt"]')?.focus();
    });
  }

  function startFirstThread() {
    if (!firstRunReady) {
      const ready = readyHarness(harnesses, profileCatalog);
      if (ready) void switchHarness(ready);
    }
    dismissProviderOnboarding();
    if (tourDone) {
      focusComposer();
      return;
    }
    tourReturnFocus.current = null;
    setTourStep(0);
  }

  async function handleProviderConnected(providerId: string) {
    const updated = await refreshHarnesses();
    const catalog = await refreshProfiles();
    const harness = updated.find((entry) => entry.id === providerId);
    if (harness) {
      setSelected(harness.id);
      const profile =
        catalog?.providers.find((entry) => entry.id === providerId)?.active ??
        harness.profile ??
        "default";
      const selectionKey = composerSelectionKey(harness.id, profile);
      const remembered = harnessSelections.current[selectionKey];
      const selection = await loadHarness(harness, remembered, profile);
      if (selection) rememberHarnessSelection(selectionKey, selection.model, selection.effort);
    }
  }

  async function switchProfile(provider: string, profile: string) {
    const requestId = profileActions.begin(provider, profile);
    if (requestId === null) return;
    const threadId = thread?.id ?? null;
    setProfileMessage(null);
    if (selectedRef.current === provider) {
      setModelsLoading(true);
      setModels([]);
    }
    try {
      const catalog = await request<ProfileCatalog>("profile-use", {
        provider,
        profile,
        cwd: cwd || undefined,
      });
      if (!profileActions.isCurrent(provider, requestId)) return;
      applyProfiles(catalog);
      const updatedHarnesses = await refreshHarnesses();
      if (!profileActions.isCurrent(provider, requestId)) return;
      const targetHarness =
        updatedHarnesses.find((entry) => entry.id === provider) ??
        harnesses.find((entry) => entry.id === provider);
      const selectedProfileRow = catalog.providers
        .find((entry) => entry.id === provider)
        ?.profiles.find((entry) => entry.name === profile);
      if (selectedRef.current === provider && targetHarness) {
        const key = composerSelectionKey(provider, profile);
        const remembered = harnessSelections.current[key];
        const preview =
          remembered?.model?.trim() ||
          selectedProfileRow?.model?.trim() ||
          targetHarness.model?.trim() ||
          "";
        if (preview) setModel(preview);
        const selection = await loadHarness(targetHarness, remembered, profile);
        if (!profileActions.isCurrent(provider, requestId)) return;
        if (selection) {
          rememberHarnessSelection(key, selection.model, selection.effort);
          if (threadId !== null && activeThreadIdRef.current === threadId) {
            await persistThreadConfig({
              provider,
              model: selection.model,
              effort: selection.effort,
            });
          }
        }
      }
      if (!profileActions.isCurrent(provider, requestId)) return;
      const codexProfile = selectedProfileRow?.codex_profile;
      setProfileMessage(profileSwitchMessage(provider, profile, codexProfile));
      profileActions.done(provider, requestId);
    } catch (caught) {
      if (profileActions.isCurrent(provider, requestId)) {
        profileActions.fail(provider, requestId, String(caught));
      }
    } finally {
      if (selectedRef.current === provider) setModelsLoading(false);
    }
  }

  async function useProfile(provider: string) {
    const profile = profileForms[provider] ?? "default";
    await switchProfile(provider, profile);
  }

  /// Replays the profile switch that failed on this provider row, using the
  /// profile the user asked for rather than whatever the select shows now.
  function retryProfileAction(provider: string) {
    const profile = profileActionRow(profileActions.state, provider).retryProfile;
    if (profile === null) return;
    setProfileForms((current) => ({ ...current, [provider]: profile }));
    void switchProfile(provider, profile);
  }

  /// Every page-level action error is cleared once a real host request
  /// succeeds again, so a transport timeout cannot linger in a banner,
  /// sidebar, or action notice after the host is reachable.
  function clearTransportErrors() {
    const clear = (setter: (update: (current: string | null) => string | null) => void) =>
      setter((current) => (current && isTransportError(current) ? null : current));
    clear(setError);
    clear(setBrowserError);
    clear(setProjectPreviewError);
    gitActions.clearTransportErrors(isTransportError);
    checkpointDiffActions.clearTransportErrors(isTransportError);
    threadsLoad.clearErrorIf(isTransportError);
    for (const load of [
      activityLoad,
      changesLoad,
      checksLoad,
      gitWorkflowLoad,
      usageLoad,
      worktreesLoad,
    ]) {
      load.clearErrorIf(isTransportError);
    }
    clear(setProfileMessage);
  }

  useEffect(() => {
    return subscribeTransportHealth((event) => {
      if (event.ok) {
        dispatchHostHealth({ type: "transport-ok" });
        clearTransportErrors();
      } else {
        dispatchHostHealth({ type: "transport-failed", detail: event.detail });
      }
    });
  }, []);

  async function reconnectHost() {
    if (reconnecting) return;
    setReconnecting(true);
    dispatchHostHealth({ type: "reconnect-start" });
    setError(null);
    try {
      const result = await sendDirectRequest<HostStatusPayload>("status");
      const ping = await sendDirectRequest<HostPing>("ping");
      setHostInfo(parseHostPing(ping));
      dispatchHostHealth({ type: "boot-connected" });
      if (typeof result.permission_ceiling === "string" && result.permission_ceiling) {
        setGrantCeiling(result.permission_ceiling);
      }
      setHostUsage(parseHostUsage(result.usage));
      void refreshThreads();
      void refreshHarnesses().catch(() => undefined);
      void refreshHelperUpdate();
    } catch (caught) {
      dispatchHostHealth({ type: "reconnect-failed", detail: String(caught) });
    } finally {
      setReconnecting(false);
    }
  }

  /// A real host readiness probe: `status` traverses the store worker, so a
  /// wedged store cannot masquerade as a connected helper the way a bare ping
  /// can. It bypasses transport-health events so polling stays quiet.
  async function probeHelper(): Promise<HostStatusPayload | null> {
    try {
      return await sendDirectRequest<HostStatusPayload>("status");
    } catch {
      return null;
    }
  }

  /// One recovery per helper screen: a manual retry and the background poll
  /// can both answer, and only the first may advance into the workspace.
  function finishHelperRecovery(status: HostStatusPayload) {
    if (helperRecoveredRef.current) return;
    helperRecoveredRef.current = true;
    recoveredHostRef.current = status;
    setError(null);
    dispatchHostHealth({ type: "helper-probe-succeeded" });
    setHelperChecking(false);
    projectListLoad.pending();
    setProfilesLoading(true);
    setBootNonce((value) => value + 1);
  }

  function retryHelperHost() {
    if (helperChecking) return;
    setHelperChecking(true);
    setError(null);
    void probeHelper().then((status) => {
      if (!status) {
        setHelperChecking(false);
        return;
      }
      finishHelperRecovery(status);
    });
  }

  /// Chooser recovery: one `status` probe proves the helper is back, bumps the
  /// gate epoch so older timeouts cannot lock the chooser again, and reloads
  /// the recent projects. A failed probe keeps the chooser locked in place.
  async function retryChooserHost() {
    if (chooserGateRef.current.phase === "probing" || reconnecting) return;
    applyChooserGate({ type: "retry-start" });
    try {
      const status = await sendDirectRequest<HostStatusPayload>("status");
      if (
        typeof status.permission_ceiling === "string" &&
        status.permission_ceiling
      ) {
        setGrantCeiling(status.permission_ceiling);
      }
      setHostUsage(parseHostUsage(status.usage));
      dispatchHostHealth({ type: "boot-connected" });
      applyChooserGate({ type: "retry-ok" });
      setProjectPreviewError(null);
      setError((current) =>
        current && isTransportError(current) ? null : current,
      );
      loadRecentProjects();
    } catch (caught) {
      applyChooserGate({ type: "retry-failed", detail: String(caught) });
    }
  }

  // While the helper setup screen is up, keep checking in the background with
  // bounded backoff so installing the helper advances to Choose a project
  // without a reload or click.
  useEffect(() => {
    if (!helperVisible) return;
    helperRecoveredRef.current = false;
    let cancelled = false;
    let attempt = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const tick = async () => {
      if (cancelled) return;
      const status = await probeHelper();
      if (cancelled) return;
      if (status) {
        finishHelperRecovery(status);
        return;
      }
      timer = setTimeout(() => {
        void tick();
      }, helperPollDelay(attempt));
      attempt += 1;
    };
    timer = setTimeout(() => {
      void tick();
    }, helperPollDelay(0));
    return () => {
      cancelled = true;
      if (timer !== undefined) clearTimeout(timer);
    };
  }, [helperVisible]);

  async function refreshHarnesses() {
    const catalog = await request<{ harnesses: Harness[] }>("harnesses");
    setHarnesses(catalog.harnesses);
    return catalog.harnesses;
  }

  /// Asks the host for one fresh status snapshot for `statusCwd`: the folder
  /// the settled request used (an install payload keeps its own cwd, even
  /// when Try again runs after the project changed), else the open project.
  /// Only the newest status request paints `openBrowser`, so two installs
  /// settling out of order can never show an older snapshot over a newer one.
  /// A failed refresh leaves the snapshot the settled reply already merged in
  /// place.
  function refreshOpenBrowserStatus(statusCwd: string | null = cwd || null) {
    const statusId = openBrowserSetup.beginStatus();
    void request<OpenBrowserStatus>("openbrowser-status", {
      cwd: statusCwd || undefined,
    })
      .then((status) => {
        if (openBrowserSetup.isStatusCurrent(statusId)) setOpenBrowser(status);
      })
      .catch(() => undefined);
  }

  /// Runs one OpenBrowser install for its exact payload. A reply for an older
  /// request for the same kind is dropped before it paints a notice or a
  /// failure. A settled install merges only its own kind's fields from the
  /// reply snapshot, so the section stays right when the follow-up status
  /// refresh fails, then asks for one fresh status snapshot for the full
  /// picture. A transport failure may still have run on the host, so it
  /// refreshes the status too.
  async function runOpenBrowserInstall(
    payload: OpenBrowserInstallPayload,
    requestId: number,
  ) {
    try {
      const result = await request<OpenBrowserInstallResult>("openbrowser-install", {
        kind: payload.kind,
        target: payload.target,
        cwd: payload.cwd ?? undefined,
      });
      if (!openBrowserSetup.isInstallCurrent(payload.kind, requestId)) return;
      setOpenBrowser((current) =>
        current
          ? mergeOpenBrowserInstallStatus(current, result.status, payload)
          : result.status,
      );
      refreshOpenBrowserStatus(payload.cwd);
      const notice = openBrowserInstallNotice(payload, result);
      if (notice.tone === "error") {
        openBrowserSetup.installFailed(payload.kind, requestId, notice.message);
      } else {
        openBrowserSetup.installDone(payload.kind, requestId, notice);
      }
    } catch (caught) {
      if (!openBrowserSetup.isInstallCurrent(payload.kind, requestId)) return;
      refreshOpenBrowserStatus(payload.cwd);
      openBrowserSetup.installFailed(
        payload.kind,
        requestId,
        String(caught),
      );
    }
  }

  function installOpenBrowser(kind: OpenBrowserInstallKind) {
    const payload: OpenBrowserInstallPayload = {
      kind,
      target: openBrowserTarget,
      cwd: cwd || null,
    };
    const requestId = openBrowserSetup.beginInstall(payload);
    if (requestId === null) return;
    void runOpenBrowserInstall(payload, requestId);
  }

  /// Replays the install that failed on this button with the exact payload it
  /// used. Clearing the failure unmounts the Try again that held focus, and
  /// the retried button is disabled while it runs, so focus is restored when
  /// the retried install settles.
  function retryInstallOpenBrowser(kind: OpenBrowserInstallKind) {
    const next = openBrowserSetup.retry(kind);
    if (!next) return;
    openBrowserRetry.current = kind;
    void runOpenBrowserInstall(next.payload, next.requestId);
  }

  function applyThreadList(list: ThreadSummary[]) {
    setThreads(list);
    setThread((current) => {
      if (!current) return current;
      const summary = list.find((entry) => entry.id === current.id);
      if (!summary) return current;
      const goal = summary.goal ?? null;
      const paused = summary.goal_paused ?? false;
      const status =
        summary.goal_status ?? (paused ? "paused" : "active");
      const startedAt = summary.goal_started_at ?? null;
      const pausedAt = summary.goal_paused_at ?? null;
      const checks = summary.goal_checks ?? 0;
      const lastCheck = summary.goal_last_check ?? null;
      const projectRoot = summary.project_root ?? current.project_root ?? null;
      if (
        (current.goal ?? null) === goal &&
        Boolean(current.goal_paused) === paused &&
        goalStatusFromThread(current) === status &&
        (current.goal_started_at ?? null) === startedAt &&
        (current.goal_paused_at ?? null) === pausedAt &&
        (current.goal_checks ?? 0) === checks &&
        (current.goal_last_check ?? null) === lastCheck &&
        (current.project_root ?? null) === projectRoot
      ) {
        return current;
      }
      const next = {
        ...current,
        project_root: projectRoot,
        goal,
        goal_paused: paused,
        goal_status: status,
        goal_started_at: startedAt,
        goal_paused_at: pausedAt,
        goal_checks: checks,
        goal_last_check: lastCheck,
      };
      void chrome.storage.local.set({ thread: next });
      return next;
    });
  }

  type ThreadListFetch =
    | { ok: true; threads: ThreadSummary[] }
    | { ok: false; error: string };

  /// Reads the sidebar list through the shared sequence. A reply paints the
  /// list only when it still belongs to the newest request, while the thread
  /// summaries are still returned so a history or imported resolve can open
  /// its thread even when a background refresh superseded the paint.
  async function fetchThreadList(): Promise<ThreadListFetch> {
    const requestId = threadsLoad.begin();
    try {
      const listed = await request<{ threads: ThreadSummary[] }>("threads", {
        include_archived: true,
      });
      if (threadsLoad.isCurrent(requestId)) {
        threadsLoad.ok(requestId);
        applyThreadList(listed.threads);
      }
      return { ok: true, threads: listed.threads };
    } catch (caught) {
      const message = String(caught);
      if (threadsLoad.isCurrent(requestId)) {
        threadsLoad.fail(requestId, message);
      }
      return { ok: false, error: message };
    }
  }

  async function refreshThreads() {
    await fetchThreadList();
  }

  async function runLocalImportScan(
    targetCwd = viewRef.current.cwd,
    options?: { afterPending?: boolean },
  ): Promise<LocalImportReport | null> {
    let decision = localImportScan.request(
      targetCwd,
      options?.afterPending === true,
    );
    while (decision.kind === "wait") {
      await localImportScan.whenIdle();
      decision = localImportScan.request(targetCwd, true);
    }
    if (decision.kind !== "start") return null;
    const requestId = decision.requestId;
    const args: Record<string, unknown> = {};
    if (targetCwd) args.cwd = targetCwd;
    try {
      const report = await request<LocalImportReport>("local-import", args);
      if (!localImportScan.isCurrent(requestId)) return null;
      localImportScan.done(requestId);
      setLocalImport((current) => mergeLocalImportReport(current, report));
      await refreshThreads();
      return report;
    } catch (caught) {
      if (localImportScan.isCurrent(requestId)) {
        localImportScan.fail(requestId, String(caught));
      }
      return null;
    }
  }

  function refreshLocalImport(options?: { afterPending?: boolean }) {
    return runLocalImportScan(viewRef.current.cwd, options);
  }

  /// Replays the scan that failed with the exact cwd it used, rather than
  /// re-deriving the target from the current project.
  function retryLocalImport() {
    const retryCwd = localImportScanView(localImportScan.state).retryCwd;
    if (retryCwd === null) return;
    void runLocalImportScan(retryCwd);
  }

  function toggleMcpSyncHarness(id: McpSyncHarnessId) {
    mcpAction.clearNotice("sync");
    setMcpSyncTargets((current) => {
      const next = current.includes(id)
        ? current.filter((entry) => entry !== id)
        : [...current, id];
      return mcpSyncHarnessChoices
        .map((choice) => choice.id)
        .filter((choice) => next.includes(choice));
    });
  }

  async function runMcpAction(kind: McpActionKind, harnesses: McpSyncHarnessId[]) {
    if (harnesses.length === 0) return;
    const requestId = mcpAction.begin(kind, harnesses);
    if (requestId === null) return;
    setError(null);
    try {
      if (kind === "sync") {
        const result = await request<McpSyncResult>("mcp-sync", { harnesses });
        await refreshLocalImport({ afterPending: true });
        mcpAction.done(kind, requestId, mcpSyncSummary(result));
      } else {
        const result = await request<McpRestoreResult>("mcp-restore", { harnesses });
        await refreshLocalImport({ afterPending: true });
        mcpAction.done(kind, requestId, mcpRestoreSummary(result));
      }
    } catch (caught) {
      mcpAction.fail(kind, requestId, String(caught), harnesses);
    }
  }

  function syncMcpServers() {
    void runMcpAction("sync", mcpSyncTargets);
  }

  function toggleMcpRestoreHarness(id: McpSyncHarnessId) {
    mcpAction.clearNotice("restore");
    setMcpRestoreTargets((current) => {
      const next = current.includes(id)
        ? current.filter((entry) => entry !== id)
        : [...current, id];
      return mcpSyncHarnessChoices
        .map((choice) => choice.id)
        .filter((choice) => next.includes(choice));
    });
  }

  function restoreMcpBackups() {
    void runMcpAction("restore", mcpRestoreTargets);
  }

  function retryMcpAction(kind: McpActionKind) {
    const failure = mcpActionView(mcpAction.state, kind).failure;
    if (!failure) return;
    if (kind === "sync") setMcpSyncTargets(failure.harnesses);
    else setMcpRestoreTargets(failure.harnesses);
    void runMcpAction(kind, failure.harnesses);
  }

  async function refreshSkillTargets() {
    const requestId = skillTargetsLoad.begin();
    try {
      const page = await request<SkillTargetsPage>("skill-targets", {});
      if (!skillTargetsLoad.isCurrent(requestId)) return;
      setSkillTargets(page.targets);
      skillTargetsLoad.ok(requestId);
    } catch (caught) {
      if (!skillTargetsLoad.isCurrent(requestId)) return;
      skillTargetsLoad.fail(requestId, String(caught));
    }
  }

  function skillTargetLabel(id: string) {
    return harnesses.find((harness) => harness.id === id)?.name ?? id;
  }

  function beginSkillPublishForm(skill: { name: string; source: string; path: string }) {
    const key = skillPublishKey(skill.source, skill.name);
    skillPublishActions.open(
      key,
      defaultSkillPublishTarget(skill.source, skillTargets),
    );
  }

  async function runSkillPublish(key: string, payload: SkillPublishPayload) {
    const requestId = skillPublishActions.begin(key, payload);
    if (requestId === null) return;
    setError(null);
    try {
      const result = await request<SkillPublishResult>("skill-publish", {
        skill: payload.skill,
        from: payload.source,
        path: payload.path,
        to: payload.target,
        replace: payload.replace,
        cwd: payload.cwd,
      });
      if (!skillPublishActions.isCurrent(key, requestId)) return;
      skillPublishActions.done(
        key,
        requestId,
        skillPublishSummary(result, skillTargetLabel),
      );
      await refreshLocalImport({ afterPending: true });
    } catch (caught) {
      if (skillPublishActions.isCurrent(key, requestId)) {
        skillPublishActions.fail(key, requestId, String(caught));
      }
    }
  }

  function confirmSkillPublish(skill: { name: string; source: string; path: string }) {
    const key = skillPublishKey(skill.source, skill.name);
    const row = skillPublishRow(skillPublishActions.state, key);
    if (!row.form || !row.form.target || row.busy) return;
    void runSkillPublish(key, {
      skill: skill.name,
      source: skill.source,
      path: skill.path,
      target: row.form.target,
      replace: row.form.replace,
      cwd: thread?.cwd || cwd || undefined,
    });
  }

  function retrySkillPublish(key: string) {
    const payload = skillPublishRow(skillPublishActions.state, key).retryRequest;
    if (!payload) return;
    void runSkillPublish(key, payload);
  }

  async function refreshRemoteAccess() {
    const requestId = remoteAccess.beginLoad();
    try {
      const raw = await request<unknown>("remote-status", {});
      if (!remoteAccess.isLoadCurrent(requestId)) return;
      remoteAccess.loadOk(requestId, parseRemoteStatus(raw));
    } catch (caught) {
      if (!remoteAccess.isLoadCurrent(requestId)) return;
      remoteAccess.loadFail(requestId, String(caught));
    }
  }

  /// Runs one Remote access action. `target` is the device id for revoke.
  async function runRemoteAction(kind: RemoteActionKind, target?: string) {
    const requestId = remoteAccess.begin(kind, target);
    if (requestId === null) return;
    try {
      if (kind === "revoke") {
        const raw = await request<unknown>("remote-revoke", {
          id: target ?? "",
        });
        if (!remoteAccess.isActionCurrent(requestId)) return;
        const parsed = parseRemoteRevoke(raw);
        if (parsed === null) {
          remoteAccess.fail(requestId, "Remote access did not confirm the revoke");
          return;
        }
        remoteAccess.done(requestId, parsed);
        return;
      }
      const command =
        kind === "enable"
          ? "remote-enable"
          : kind === "disable"
            ? "remote-disable"
            : "remote-pair-code";
      const raw = await request<unknown>(command, {});
      if (!remoteAccess.isActionCurrent(requestId)) return;
      remoteAccess.done(requestId, {
        kind: "status",
        status: parseRemoteStatus(raw),
      });
    } catch (caught) {
      if (!remoteAccess.isActionCurrent(requestId)) return;
      remoteAccess.fail(requestId, String(caught));
    }
  }

  function retryRemoteAction() {
    const failed = remoteAccess.state.failedAction;
    if (failed === null) return;
    void runRemoteAction(failed, remoteAccess.state.failedTarget ?? undefined);
  }

  async function refreshTasks() {
    const cwdForTasks = taskCwd;
    if (!cwdForTasks) return;
    const requestId = tasksRefresh.begin(cwdForTasks);
    if (requestId === null) return;
    try {
      const report = await request<TaskReport>("tasks-list", { cwd: cwdForTasks });
      if (!tasksRefresh.isCurrent(cwdForTasks, requestId)) return;
      tasksRefresh.done(cwdForTasks, requestId, report);
    } catch (caught) {
      if (!tasksRefresh.isCurrent(cwdForTasks, requestId)) return;
      tasksRefresh.fail(cwdForTasks, requestId, String(caught));
    }
  }

  async function startTask(target: TaskStart) {
    if (!selected || !taskCwd) return;
    const key = taskKey(target);
    const requestId = taskStarts.begin(key, target);
    if (requestId === null) return;
    setError(null);
    setTaskNotice(null);
    try {
      const result = await request<{
        thread: Thread;
        prompt: string;
        branch: string;
        path: string;
      }>("task-start", {
        cwd: taskCwd,
        provider: selected,
        model: model || undefined,
        effort: effort || undefined,
        ...target,
      });
      if (!taskStarts.isCurrent(key, requestId)) return;
      taskStarts.done(key, requestId);
      openThread({
        id: result.thread.id,
        title: result.thread.title,
        cwd: result.thread.cwd,
        provider: result.thread.provider,
        model: result.thread.model,
        effort: result.thread.effort,
        permission_mode: result.thread.permission_mode,
        running_turns: 0,
        archived: false,
      });
      setPrompt(result.prompt);
      saveDraft(result.thread.id, result.prompt);
      setTaskNotice(`Started ${taskStartLabel(target)} on branch ${result.branch}`);
      await refreshThreads();
    } catch (caught) {
      if (taskStarts.isCurrent(key, requestId)) {
        taskStarts.fail(key, requestId, String(caught));
      }
    }
  }

  /// Replays the task start that failed on this task row, using the target the
  /// user asked for rather than whatever a refreshed listing shows now.
  function retryTaskStart(key: string) {
    const target = taskStartRow(taskStarts.state, key).retryTarget;
    if (target === null) return;
    void startTask(target);
  }

  async function refreshSchedules() {
    const requestId = scheduleActions.begin(SCHEDULE_PAGE_KEY, "refresh");
    if (requestId === null) return;
    setError(null);
    try {
      const page = await request<SchedulesPage>("schedule-list", {});
      if (!scheduleActions.isCurrent(SCHEDULE_PAGE_KEY, requestId)) return;
      setSchedules(page.schedules);
      setSchedulesLoaded(true);
      scheduleActions.done(SCHEDULE_PAGE_KEY, requestId);
    } catch (caught) {
      if (!scheduleActions.isCurrent(SCHEDULE_PAGE_KEY, requestId)) return;
      scheduleActions.fail(SCHEDULE_PAGE_KEY, requestId, "refresh", String(caught));
      setSchedulesLoaded(true);
    }
  }

  async function refreshAllScheduleRuns() {
    const requestId = scheduleActions.begin(SCHEDULE_PAGE_KEY, "runs");
    if (requestId === null) return;
    setError(null);
    try {
      const page = await request<{ runs: ScheduleRun[] }>("schedule-runs", {
        limit: 20,
      });
      if (!scheduleActions.isCurrent(SCHEDULE_PAGE_KEY, requestId)) return;
      setAllScheduleRuns(page.runs);
      scheduleActions.done(SCHEDULE_PAGE_KEY, requestId);
    } catch (caught) {
      if (scheduleActions.isCurrent(SCHEDULE_PAGE_KEY, requestId)) {
        scheduleActions.fail(SCHEDULE_PAGE_KEY, requestId, "runs", String(caught));
      }
    } finally {
      setAllRunsLoaded(true);
    }
  }

  async function loadScheduleRuns(row: ScheduleRow) {
    const requestId = scheduleActions.begin(row.id, "runs");
    if (requestId === null) return;
    setError(null);
    try {
      const page = await request<{ runs: ScheduleRun[] }>("schedule-runs", {
        schedule: row.id,
        limit: 10,
      });
      if (!scheduleActions.isCurrent(row.id, requestId)) return;
      setScheduleRuns((current) => ({ ...current, [row.id]: page.runs }));
      setScheduleRunOpen(row.id);
      scheduleActions.done(row.id, requestId);
    } catch (caught) {
      if (scheduleActions.isCurrent(row.id, requestId)) {
        scheduleActions.fail(row.id, requestId, "runs", String(caught));
      }
    }
  }

  function toggleScheduleRuns(row: ScheduleRow) {
    if (scheduleRunOpen === row.id) {
      setScheduleRunOpen(null);
      return;
    }
    void loadScheduleRuns(row);
  }

  async function triggerSchedule(row: ScheduleRow) {
    const requestId = scheduleActions.begin(row.id, "trigger");
    if (requestId === null) return;
    setError(null);
    setScheduleNotice(null);
    try {
      const result = await request<{
        run: ScheduleRun;
        accepted: boolean;
        schedule: ScheduleRow;
      }>("schedule-trigger", { id: row.id });
      if (!scheduleActions.isCurrent(row.id, requestId)) return;
      setSchedules((current) =>
        current.map((entry) =>
          entry.id === result.schedule.id ? result.schedule : entry,
        ),
      );
      setScheduleRuns((current) => ({
        ...current,
        [row.id]: [result.run, ...(current[row.id] ?? [])].slice(0, 10),
      }));
      setScheduleNotice(
        `Running ${row.expression} now on ${scheduleThreadLabel(row, threads)}.`,
      );
      scheduleActions.done(row.id, requestId);
      void refreshThreads();
    } catch (caught) {
      if (scheduleActions.isCurrent(row.id, requestId)) {
        scheduleActions.fail(row.id, requestId, "trigger", String(caught));
      }
    }
  }

  async function createSchedule() {
    const problem = validateScheduleForm(scheduleForm);
    if (problem) {
      setScheduleNotice(problem);
      return;
    }
    const requestId = scheduleActions.begin(SCHEDULE_PAGE_KEY, "create");
    if (requestId === null) return;
    setError(null);
    setScheduleNotice(null);
    try {
      const result = await request<{ schedule: ScheduleRow }>("schedule-add", {
        thread: scheduleForm.thread.trim(),
        cron: scheduleForm.cron.trim(),
        prompt: scheduleForm.prompt.trim(),
      });
      if (!scheduleActions.isCurrent(SCHEDULE_PAGE_KEY, requestId)) return;
      setSchedules((current) =>
        [...current.filter((row) => row.id !== result.schedule.id), result.schedule].sort(
          (left, right) =>
            left.next_run_at.localeCompare(right.next_run_at) ||
            left.id.localeCompare(right.id),
        ),
      );
      setScheduleForm((current) => ({ ...current, cron: "", prompt: "" }));
      setScheduleNotice("Automation created.");
      setSchedulesLoaded(true);
      scheduleActions.done(SCHEDULE_PAGE_KEY, requestId);
    } catch (caught) {
      if (scheduleActions.isCurrent(SCHEDULE_PAGE_KEY, requestId)) {
        scheduleActions.fail(SCHEDULE_PAGE_KEY, requestId, "create", String(caught));
      }
    }
  }

  async function setScheduleEnabled(row: ScheduleRow, enabled: boolean) {
    const action = enabled ? "resume" : "pause";
    const requestId = scheduleActions.begin(row.id, action);
    if (requestId === null) return;
    setError(null);
    setScheduleNotice(null);
    try {
      const result = await request<{ schedule: ScheduleRow }>(
        enabled ? "schedule-resume" : "schedule-pause",
        { id: row.id },
      );
      if (!scheduleActions.isCurrent(row.id, requestId)) return;
      setSchedules((current) =>
        current.map((entry) =>
          entry.id === result.schedule.id ? result.schedule : entry,
        ),
      );
      setScheduleNotice(enabled ? "Automation resumed." : "Automation paused.");
      scheduleActions.done(row.id, requestId);
    } catch (caught) {
      if (scheduleActions.isCurrent(row.id, requestId)) {
        scheduleActions.fail(row.id, requestId, action, String(caught));
      }
    }
  }

  async function removeSchedule(row: ScheduleRow) {
    const requestId = scheduleActions.begin(row.id, "remove");
    if (requestId === null) return;
    setError(null);
    setScheduleNotice(null);
    try {
      await request<{ removed: boolean }>("schedule-remove", { id: row.id });
      if (!scheduleActions.isCurrent(row.id, requestId)) return;
      setSchedules((current) => current.filter((entry) => entry.id !== row.id));
      setPendingScheduleDelete((pending) => (pending === row.id ? null : pending));
      setScheduleRunOpen((open) => (open === row.id ? null : open));
      setScheduleNotice("Automation removed.");
      scheduleActions.done(row.id, requestId);
    } catch (caught) {
      if (scheduleActions.isCurrent(row.id, requestId)) {
        scheduleActions.fail(row.id, requestId, "remove", String(caught));
      }
    }
  }

  /// Replays the action that failed on this schedule row.
  function retryScheduleAction(row: ScheduleRow) {
    const view = scheduleActionRow(scheduleActions.state, row.id);
    if (!view.retryAction) return;
    if (view.retryAction === "pause") {
      void setScheduleEnabled(row, false);
    } else if (view.retryAction === "resume") {
      void setScheduleEnabled(row, true);
    } else if (view.retryAction === "trigger") {
      void triggerSchedule(row);
    } else if (view.retryAction === "remove") {
      void removeSchedule(row);
    } else if (view.retryAction === "runs") {
      void loadScheduleRuns(row);
    }
  }

  /// Replays the page action (refresh, create, or runs) that failed.
  function retrySchedulePage() {
    const view = scheduleActionRow(scheduleActions.state, SCHEDULE_PAGE_KEY);
    if (view.retryAction === "refresh") void refreshSchedules();
    else if (view.retryAction === "create") void createSchedule();
    else if (view.retryAction === "runs") void refreshAllScheduleRuns();
  }

  function saveQuickCommands(next: { id: string; label: string; command: string }[]) {
    setQuickCommands(next);
    void chrome.storage.local.set({ quickCommands: next });
  }

  function addQuickCommand() {
    const label = quickLabel.trim();
    const command = quickCommand.trim();
    if (!label || !command) return;
    saveQuickCommands([...quickCommands, { id: crypto.randomUUID(), label, command }]);
    setQuickLabel("");
    setQuickCommand("");
  }

  function deleteQuickCommand(id: string) {
    saveQuickCommands(quickCommands.filter((entry) => entry.id !== id));
  }

  function encodeBase64(text: string) {
    const bytes = new TextEncoder().encode(text);
    let binary = "";
    for (const byte of bytes) binary += String.fromCharCode(byte);
    return btoa(binary);
  }

  async function runQuickCommand(entry: { id: string; command: string }) {
    const requestId = quickCommandActions.begin(entry.id, entry.command);
    if (requestId === null) return;
    try {
      openTerminalPanel();
      let id: string | null = null;
      for (let attempt = 0; attempt < 50; attempt++) {
        const stored = await chrome.storage.local.get("ptyId");
        if (typeof stored.ptyId === "string") {
          id = stored.ptyId;
          break;
        }
        await new Promise((resolve) => setTimeout(resolve, 100));
      }
      if (!id) {
        if (quickCommandActions.isCurrent(entry.id, requestId)) {
          quickCommandActions.fail(
            entry.id,
            requestId,
            entry.command,
            "the terminal did not open a PTY",
          );
        }
        return;
      }
      await request("pty-write", { id, data: encodeBase64(`${entry.command}\n`) });
      if (!quickCommandActions.isCurrent(entry.id, requestId)) return;
      quickCommandActions.done(entry.id, requestId);
    } catch (caught) {
      if (quickCommandActions.isCurrent(entry.id, requestId)) {
        quickCommandActions.fail(entry.id, requestId, entry.command, String(caught));
      }
    }
  }

  /// The draft slot the composer on screen writes to: the open thread's
  /// draft, or on New thread the slot the user opened. Read from the live
  /// refs so a late reply writes to the slot the user is on now.
  function composerDraftKey(): string {
    return activeThreadIdRef.current ?? newDraftSlotRef.current;
  }

  function saveDraft(threadId: string, text: string) {
    setDrafts((current) => {
      const next = { ...current };
      if (text) next[threadId] = text;
      else delete next[threadId];
      void chrome.storage.local.set({ drafts: next });
      return next;
    });
  }

  function clearDraft(threadId: string) {
    saveDraft(threadId, "");
  }

  /// Clears a thread's saved draft only while it still holds the text the run
  /// delivered, so a newer draft the user typed meanwhile survives.
  function clearDraftIf(threadId: string, text: string) {
    if (!text) return;
    setDrafts((current) => {
      if ((current[threadId] ?? "") !== text) return current;
      const next = { ...current };
      delete next[threadId];
      void chrome.storage.local.set({ drafts: next });
      return next;
    });
  }

  /// Puts the unsent text back in its thread's draft when a failed send left
  /// that draft empty, so the message survives leaving the thread; a newer
  /// draft the user typed meanwhile wins. The thread on screen is read from
  /// the live ref, never the render that started the failed send.
  function restoreDraft(threadId: string, text: string) {
    if (!text.trim()) return;
    if (composerDraftKey() === threadId) {
      setPrompt((current) => (current.trim() === "" ? text : current));
    }
    setDrafts((current) => {
      const next = restoreDraftSlot(current, threadId, text);
      if (next === current) return current;
      void chrome.storage.local.set({ drafts: next });
      return next;
    });
  }

  function discardDraft(threadId: string) {
    clearDraft(threadId);
    if (composerDraftKey() !== threadId) return;
    setPrompt("");
    composerSend.promptEdited();
  }

  function openDraft(threadId: string) {
    const summary = threads.find((entry) => entry.id === threadId);
    if (summary) {
      openThread(summary);
      return;
    }
    // A draft key that is not a thread belongs to the New thread composer:
    // open New thread on that slot so its edits and Send write to this row.
    resetThread();
    newDraftSlotRef.current = threadId;
    setPrompt(drafts[threadId] ?? "");
    window.history.pushState({ batonThread: null }, "");
  }

  /// Queue reads paint only while their thread is still the one on screen, so
  /// a reply that lands after a thread switch never repaints the previous
  /// thread's queue or its error on the next thread.
  async function refreshQueue(threadId: string) {
    try {
      const page = await request<QueuePage>("queue", { thread: threadId });
      if (activeThreadIdRef.current === threadId) setQueue(page.queue);
      return page.queue;
    } catch (caught) {
      if (activeThreadIdRef.current === threadId) setError(String(caught));
      return [];
    }
  }

  async function drainNext(
    threadId: string,
  ): Promise<"drained" | "busy" | "idle" | "error" | "transport" | null> {
    if (draining.current) return null;
    draining.current = true;
    try {
      const result = await request<QueueDrainResult>("queue-drain", {
        thread: threadId,
        idempotency_key: crypto.randomUUID(),
      });
      await refreshQueue(threadId);
      if (result.drained) {
        drainGraceUntil.current = Date.now() + 5000;
        return "drained";
      }
      if (result.busy) {
        if (activeThreadIdRef.current === threadId) {
          applyTurnPoll(ensureTurnPoll(turnPollRef.current, Date.now()));
        }
        return "busy";
      }
      return "idle";
    } catch (caught) {
      const detail = String(caught);
      if (isTransportError(detail)) return "transport";
      if (activeThreadIdRef.current === threadId) setError(detail);
      return "error";
    } finally {
      draining.current = false;
    }
  }

  /// Starts one turn-control request and clears the previous banner and turn
  /// notice. A repeat click on the control that is already working is dropped.
  function startTurnControl(payload: TurnControlPayload): number | null {
    const requestId = turnControl.begin(payload);
    if (requestId === null) return null;
    setError(null);
    if (payload.kind !== "permission") setTurnNotice(null);
    return requestId;
  }

  function dispatchTurnControl(payload: TurnControlPayload, requestId: number) {
    switch (payload.kind) {
      case "steer":
        void runSteer(payload, requestId);
        return;
      case "interrupt":
        void runInterrupt(payload, requestId);
        return;
      case "retry":
        void runRetry(payload, requestId);
        return;
      case "permission":
        void runPermission(payload, requestId);
        return;
    }
  }

  /// Replays the exact payload that failed: the same text, turn, mode, and
  /// idempotency key, so a request that actually landed is replayed instead of
  /// delivered twice.
  function retryTurnControlAction(action: TurnControlAction) {
    if (!thread) return;
    const retried = turnControl.retry(thread.id, action);
    if (!retried) return;
    setError(null);
    if (action !== "permission") setTurnNotice(null);
    dispatchTurnControl(retried.payload, retried.requestId);
  }

  async function runSteer(payload: SteerPayload, requestId: number) {
    const current = () =>
      turnControl.isCurrent(payload.threadId, "steer", requestId);
    try {
      let result: SteerResult | SteerStatus = await request<SteerResult>("steer", {
        thread: payload.threadId,
        text: payload.text,
        idempotency_key: payload.idempotencyKey,
      });
      if (!current()) return;
      const deadline = Date.now() + 12000;
      while (result.pending && Date.now() < deadline) {
        await new Promise((resolve) => setTimeout(resolve, 250));
        if (!current()) return;
        result = await request<SteerStatus>("steer-status", {
          thread: payload.threadId,
          text: payload.text,
        });
        if (!current()) return;
      }
      if (result.delivered) {
        turnControl.done(payload.threadId, "steer", requestId);
        setPrompt("");
        setComposerExpanded(false);
        if (payload.reply) clearReplyTarget(payload.reply.scope, payload.reply.id, payload.reply.claim);
        setTurnNotice("Steer delivered to the running turn.");
      } else if (result.rejected) {
        await request("queue-add", {
          thread: payload.threadId,
          text: payload.text,
          // Derived from the steer key so a replayed steer queues at most once.
          idempotency_key: `${payload.idempotencyKey}:queue`,
        });
        if (!current()) return;
        await refreshQueue(payload.threadId);
        if (!current()) return;
        turnControl.done(payload.threadId, "steer", requestId);
        setPrompt("");
        setComposerExpanded(false);
        if (payload.reply) clearReplyTarget(payload.reply.scope, payload.reply.id, payload.reply.claim);
        setTurnNotice(
          `Steer not delivered (${result.reason ?? "unknown"}); queued for after this turn.`,
        );
      } else {
        turnControl.done(payload.threadId, "steer", requestId);
        setTurnNotice("Steer sent; the harness has not confirmed delivery.");
      }
    } catch (caught) {
      if (!current()) return;
      turnControl.fail(payload.threadId, "steer", requestId, errorText(caught));
    }
  }

  async function runInterrupt(payload: InterruptPayload, requestId: number) {
    const current = () =>
      turnControl.isCurrent(payload.threadId, "interrupt", requestId);
    try {
      const result = await request<InterruptResult>("interrupt", {
        thread: payload.threadId,
        idempotency_key: payload.idempotencyKey,
      });
      if (!current()) return;
      turnControl.done(payload.threadId, "interrupt", requestId);
      setTurnNotice(
        result.accepted ? "Interrupt requested." : "The host did not accept the interrupt.",
      );
      applyTurnPoll(ensureTurnPoll(turnPollRef.current, Date.now()));
    } catch (caught) {
      if (!current()) return;
      turnControl.fail(payload.threadId, "interrupt", requestId, errorText(caught));
    }
  }

  async function runRetry(payload: RetryPayload, requestId: number) {
    const current = () =>
      turnControl.isCurrent(payload.threadId, "retry", requestId);
    try {
      await request("retry", {
        thread: payload.threadId,
        turn: payload.turn,
        idempotency_key: payload.idempotencyKey,
      });
      if (!current()) return;
      turnControl.done(payload.threadId, "retry", requestId);
      pendingSubmit.current = { threadId: payload.threadId, text: "" };
      setRetryable([]);
      startTurnPoll(true);
      setTurnNotice(`Retrying turn ${payload.turn}...`);
    } catch (caught) {
      if (!current()) return;
      turnControl.fail(payload.threadId, "retry", requestId, errorText(caught));
    }
  }

  function steerRunning() {
    if (!thread || !prompt.trim()) return;
    const pendingReply = replyTarget;
    const previousClaims = replyClaims.current;
    const claimed = beginReplyClaim(replyClaims.current, replyScope, pendingReply);
    replyClaims.current = claimed.state;
    const payload: SteerPayload = {
      kind: "steer",
      threadId: thread.id,
      text: pendingReply
        ? withReplyQuote(prompt, pendingReply, agentLabelFor(selected))
        : prompt,
      idempotencyKey: crypto.randomUUID(),
      reply: claimed.reply,
    };
    const requestId = startTurnControl(payload);
    if (requestId === null) {
      // A dropped steer carries no request, so it must not take the strip's
      // claim from the steer that is still in flight.
      replyClaims.current = previousClaims;
      return;
    }
    void runSteer(payload, requestId);
  }

  function interruptRunning() {
    if (!thread) return;
    const payload: InterruptPayload = {
      kind: "interrupt",
      threadId: thread.id,
      idempotencyKey: crypto.randomUUID(),
    };
    const requestId = startTurnControl(payload);
    if (requestId === null) return;
    void runInterrupt(payload, requestId);
  }

  function fileScopeArgs(): Record<string, unknown> | null {
    const threadId = thread?.id;
    const cleanCwd = (thread?.cwd ?? cwd).trim();
    if (threadId) return { thread: threadId };
    if (cleanCwd) return { cwd: cleanCwd };
    return null;
  }

  async function loadFiles(force = false) {
    const threadId = thread?.id;
    const cleanCwd = (thread?.cwd ?? cwd).trim();
    const pending = filesPanel.beginList(
      filesScopeKey(threadId, cleanCwd),
      force,
    );
    if (!pending) return;
    try {
      const args: Record<string, unknown> = { query: "", limit: FILE_LIST_LIMIT };
      if (threadId) args.thread = threadId;
      else args.cwd = cleanCwd;
      const result = await request<FileListing>("files", args);
      filesPanel.listDone(pending, result);
    } catch (caught) {
      filesPanel.listFailed(pending, String(caught));
    }
  }

  async function runFileSearch(query: string) {
    const scope = fileScopeArgs();
    const pending = filesPanel.beginSearch(
      filesScopeKey(thread?.id, thread?.cwd ?? cwd),
      query,
    );
    if (!scope || !pending) return;
    try {
      const result = await request<FileListing>("files", {
        ...scope,
        query,
        limit: FILE_LIST_LIMIT,
      });
      filesPanel.searchDone(pending, result);
    } catch (caught) {
      filesPanel.searchFailed(pending, String(caught));
    }
  }

  async function searchFiles() {
    await runFileSearch(fileQuery.trim());
  }

  function retryFilesSearch() {
    const failure = filesPanel.state.failures.search;
    if (!failure || failure.scopeKey !== filesScope) return;
    void runFileSearch(failure.query);
  }

  function closeFilePreview() {
    fileOpenSeq.current += 1;
    setFileOpening(null);
    setFileOpenError(null);
    setFilePreview(null);
    fileEdit.close();
  }

  async function openFile(path: string) {
    const scope = fileScopeArgs();
    if (!scope) return;
    const seq = ++fileOpenSeq.current;
    setFileOpening(path);
    setFileOpenError(null);
    try {
      const preview = await request<FilePreview>("file-read", { ...scope, path });
      if (fileOpenSeq.current !== seq) return;
      setFileOpenError(null);
      setFilePreview(preview);
      fileEdit.open({
        path: preview.path,
        text: preview.text ?? "",
        sha256: preview.sha256 ?? null,
        editable: preview.editable === true,
      });
    } catch (caught) {
      if (fileOpenSeq.current !== seq) return;
      setFileOpenError({ path, message: errorText(caught) });
    } finally {
      if (fileOpenSeq.current === seq) setFileOpening(null);
    }
  }

  function startEditingFile() {
    fileEdit.beginEdit();
  }

  function editFileDraft(draft: string) {
    fileEdit.changeDraft(draft);
  }

  function cancelEditingFile() {
    fileEdit.cancelEdit();
  }

  async function saveEditedFile() {
    const scope = fileScopeArgs();
    const pending = fileEdit.beginSave();
    if (!scope || !pending) return;
    try {
      const result = await request<FileMutationResult>("file-write", {
        ...scope,
        path: pending.path,
        text: pending.text,
        expected_sha256: pending.sha256,
      });
      if (!fileEdit.isSaveCurrent(pending)) return;
      fileEdit.saveDone(pending, pending.text, result.sha256);
      setFilePreview((current) =>
        current && current.path === pending.path
          ? {
              ...current,
              kind: "text",
              text: pending.text,
              truncated: false,
              bytes: result.bytes,
              sha256: result.sha256,
              editable: true,
            }
          : current,
      );
    } catch (caught) {
      if (!fileEdit.isSaveCurrent(pending)) return;
      fileEdit.saveFailed(pending, errorText(caught));
    }
  }

  function askDeleteFile() {
    fileEdit.promptDelete();
  }

  function dismissDeleteFile() {
    fileEdit.cancelDelete();
  }

  async function deleteEditedFile() {
    const scope = fileScopeArgs();
    const pending = fileEdit.confirmDelete();
    if (!scope || !pending) return;
    try {
      await request<FileMutationResult>("file-delete", {
        ...scope,
        path: pending.path,
        expected_sha256: pending.sha256,
      });
      if (!fileEdit.isDeleteCurrent(pending)) return;
      fileEdit.deleteDone(pending);
      fileOpenSeq.current += 1;
      setFilePreview(null);
      void loadFiles(true);
    } catch (caught) {
      if (!fileEdit.isDeleteCurrent(pending)) return;
      fileEdit.deleteFailed(pending, errorText(caught));
    }
  }

  function openNewFileForm() {
    fileCreate.open();
  }

  function closeNewFileForm() {
    fileCreate.close();
  }

  function updateNewFilePath(path: string) {
    fileCreate.changePath(path);
  }

  async function createNewFile() {
    const scope = fileScopeArgs();
    const pending = fileCreate.begin();
    if (!scope || !pending) return;
    try {
      const result = await request<FileMutationResult>("file-create", {
        ...scope,
        path: pending.path,
        text: "",
      });
      if (!fileCreate.isCurrent(pending)) return;
      fileCreate.done(pending);
      setFileQuery("");
      filesPanel.clearSearch();
      void loadFiles(true);
      fileOpenSeq.current += 1;
      setFileOpenError(null);
      const preview: FilePreview = {
        path: result.path,
        kind: "text",
        text: "",
        truncated: false,
        bytes: 0,
        sha256: result.sha256,
        editable: true,
      };
      setFilePreview(preview);
      fileEdit.open({
        path: preview.path,
        text: "",
        sha256: result.sha256,
        editable: true,
      });
      fileEdit.beginEdit();
    } catch (caught) {
      if (!fileCreate.isCurrent(pending)) return;
      fileCreate.failed(pending, errorText(caught));
    }
  }

  async function runGrepSearch(query: string) {
    const scope = fileScopeArgs();
    const pending = filesPanel.beginGrep(
      filesScopeKey(thread?.id, thread?.cwd ?? cwd),
      query,
    );
    if (!scope || !pending) return;
    try {
      const result = await request<GrepListing>("grep", {
        ...scope,
        query,
        limit: 100,
      });
      filesPanel.grepDone(pending, result);
    } catch (caught) {
      filesPanel.grepFailed(pending, String(caught));
    }
  }

  async function searchGrep() {
    await runGrepSearch(grepQuery.trim());
  }

  function retryFilesGrep() {
    const failure = filesPanel.state.failures.grep;
    if (!failure || failure.scopeKey !== filesScope) return;
    void runGrepSearch(failure.query);
  }

  async function refreshWorktrees(threadId = viewRef.current.threadId ?? undefined) {
    if (!threadId) return;
    if (!isCurrentThreadTarget(threadId)) return;
    const key = panelLoadKey(threadId, "");
    const requestId = worktreesLoad.begin(key);
    try {
      const result = await request<{ worktrees: Worktree[] }>("worktrees", {
        thread: threadId,
      });
      if (!worktreesLoad.isCurrent(requestId)) return;
      if (!isCurrentThreadTarget(threadId)) {
        worktreesLoad.cancel(requestId);
        return;
      }
      setWorktrees(result.worktrees);
      worktreesLoad.ok(requestId);
    } catch (caught) {
      if (!worktreesLoad.isCurrent(requestId)) return;
      if (!isCurrentThreadTarget(threadId)) {
        worktreesLoad.cancel(requestId);
        return;
      }
      worktreesLoad.fail(requestId, String(caught));
    }
  }

  /// Reads the helper update status once when the bridge connects. A release
  /// helper with automatic updates downloads and applies a newer version
  /// silently; a development or package-managed install reports that it is
  /// not eligible so no banner appears.
  async function refreshHelperUpdate() {
    try {
      const result = await request<UpdateCheckResult>("update-check");
      setUpdateCheck(result);
      if (!result.available || !result.eligible || result.mode !== "auto") return;
      const stored = await chrome.storage.local.get("autoUpdateVersion");
      if (stored.autoUpdateVersion === result.latest) return;
      const baseline = updateAction.requestId();
      await chrome.storage.local.set({ autoUpdateVersion: result.latest });
      void applyHelperUpdate(baseline);
    } catch {
      // Update checks are optional and never block the workspace.
    }
  }

  /// One `update-apply` at a time, shared by the Update helper button and the
  /// boot auto-apply: a repeat click is dropped, a reply for an older run
  /// never paints, and a failure keeps the row open with the plain error and
  /// an idle button for one retry.
  async function applyHelperUpdate(expectedRequestId?: number) {
    const requestId = updateAction.begin(expectedRequestId);
    if (requestId === null) return;
    try {
      const applied = await request<{ updated?: boolean; message?: string }>(
        "update-apply",
      );
      if (!updateAction.isCurrent(requestId)) return;
      updateAction.done(requestId, updateAppliedMessage(applied));
      if (applied.updated) {
        setUpdateCheck((current) =>
          current ? { ...current, available: false } : current,
        );
      }
    } catch (caught) {
      if (!updateAction.isCurrent(requestId)) return;
      updateAction.fail(requestId, transportDetailMessage(String(caught)));
    }
  }

  async function refreshHostUsage() {
    try {
      const host = await request<{ usage?: unknown }>("status", {});
      const parsed = parseHostUsage(host.usage);
      if (parsed) setHostUsage(parsed);
    } catch {
      // The status bar already names the bridge state; keep the last total.
    }
  }

  async function refreshUsage(threadId = viewRef.current.threadId ?? undefined) {
    if (!threadId) return;
    if (!isCurrentThreadTarget(threadId)) return;
    const key = panelLoadKey(threadId, "");
    const requestId = usageLoad.begin(key);
    try {
      const report = await request<UsageReport>("usage", { thread: threadId });
      if (!usageLoad.isCurrent(requestId)) return;
      if (!isCurrentThreadTarget(threadId)) {
        usageLoad.cancel(requestId);
        return;
      }
      setUsage(report);
      usageLoad.ok(requestId);
      void refreshHostUsage();
    } catch (caught) {
      if (!usageLoad.isCurrent(requestId)) return;
      if (!isCurrentThreadTarget(threadId)) {
        usageLoad.cancel(requestId);
        return;
      }
      usageLoad.fail(requestId, String(caught));
    }
  }

  async function refreshChanges(threadId = viewRef.current.threadId ?? undefined) {
    if (!threadId) return;
    if (!isCurrentThreadTarget(threadId)) return;
    const key = panelLoadKey(threadId, "");
    const requestId = changesLoad.begin(key);
    try {
      const [diff, checkpointPage, reviewPage] = await Promise.all([
        request<LatestDiff>("latest-diff", { thread: threadId }),
        request<{ checkpoints: Checkpoint[] }>("checkpoints", { thread: threadId }),
        request<ReviewNotesPage>("review-notes", { thread: threadId }),
      ]);
      if (!changesLoad.isCurrent(requestId)) return;
      if (!isCurrentThreadTarget(threadId)) {
        changesLoad.cancel(requestId);
        return;
      }
      setLatestDiff(diff);
      setCheckpoints(checkpointPage.checkpoints);
      setReviewNotes(reviewPage.notes);
      changesLoad.ok(requestId);
      void refreshGitWorkflowStatus(viewRef.current.cwd, threadId);
    } catch (caught) {
      if (!changesLoad.isCurrent(requestId)) return;
      if (!isCurrentThreadTarget(threadId)) {
        changesLoad.cancel(requestId);
        return;
      }
      changesLoad.fail(requestId, String(caught));
    }
  }

  async function addReviewNote(
    anchor: { path: string; line: number; added: boolean },
    body: string,
  ): Promise<boolean> {
    if (!thread) return false;
    const requestId = reviewActions.begin(REVIEW_COMPOSER_KEY, "add");
    if (requestId === null) return false;
    setError(null);
    try {
      const result = await request<{ note: ReviewNote }>("review-note-add", {
        thread: thread.id,
        path: anchor.path,
        line: anchor.line,
        added: anchor.added,
        body,
      });
      if (!reviewActions.isCurrent(REVIEW_COMPOSER_KEY, requestId)) return false;
      reviewActions.done(REVIEW_COMPOSER_KEY, requestId);
      setReviewNotes((current) => [...current, result.note]);
      return true;
    } catch (caught) {
      if (reviewActions.isCurrent(REVIEW_COMPOSER_KEY, requestId)) {
        reviewActions.fail(REVIEW_COMPOSER_KEY, requestId, "add", String(caught));
      }
      return false;
    }
  }

  async function deleteReviewNote(id: number) {
    if (!thread) return;
    const key = reviewNoteKey(id);
    const requestId = reviewActions.begin(key, "delete");
    if (requestId === null) return;
    setError(null);
    try {
      await request("review-note-delete", { thread: thread.id, ids: [id] });
      if (!reviewActions.isCurrent(key, requestId)) return;
      reviewActions.done(key, requestId);
      setReviewNotes((current) => current.filter((note) => note.id !== id));
    } catch (caught) {
      if (reviewActions.isCurrent(key, requestId)) {
        reviewActions.fail(key, requestId, "delete", String(caught), id);
      }
    }
  }

  function retryDeleteReviewNote(id: number) {
    const failure = reviewActionRow(reviewActions.state, reviewNoteKey(id)).failure;
    if (!failure) return;
    void deleteReviewNote(id);
  }

  async function sendReviewNotes() {
    if (!thread || reviewNotes.length === 0) return;
    const requestId = reviewActions.begin(REVIEW_PAGE_KEY, "send");
    if (requestId === null) return;
    setError(null);
    try {
      const result = await request<{ count: number; steering: boolean }>(
        "review-notes-send",
        { thread: thread.id },
      );
      if (!reviewActions.isCurrent(REVIEW_PAGE_KEY, requestId)) return;
      reviewActions.done(
        REVIEW_PAGE_KEY,
        requestId,
        `Sent ${countLabel(result.count, "review note")}${
          result.steering ? " into the running turn" : ""
        }.`,
      );
      setReviewNotes([]);
      if (result.steering) {
        applyTurnPoll(
          ensureTurnPoll(
            { ...turnPollRef.current, turnRunning: true },
            Date.now(),
          ),
        );
      } else {
        startTurnPoll(true);
      }
      void refreshThreads();
    } catch (caught) {
      if (reviewActions.isCurrent(REVIEW_PAGE_KEY, requestId)) {
        reviewActions.fail(REVIEW_PAGE_KEY, requestId, "send", String(caught));
      }
    }
  }

  function retrySendReviewNotes() {
    if (!reviewSend.failure) return;
    void sendReviewNotes();
  }

  async function viewCheckpoint(turn: number) {
    if (!thread) return;
    const requestId = checkpointDiffActions.begin(turn);
    if (requestId === null) return;
    try {
      const diff = await request<CheckpointDiff>("checkpoint-diff", {
        thread: thread.id,
        turn,
      });
      if (!checkpointDiffActions.isCurrent(turn, requestId)) return;
      checkpointDiffActions.done(turn, requestId, diff);
    } catch (caught) {
      if (checkpointDiffActions.isCurrent(turn, requestId)) {
        checkpointDiffActions.fail(turn, requestId, String(caught));
      }
    }
  }

  function applySubagents(next: Subagent[]) {
    setSubagents((current) => mergeSubagentRoster(current, next));
    setSelectedSubagent((current) =>
      current
        ? (next.find((entry) => subagentKey(entry) === subagentKey(current)) ??
          current)
        : null,
    );
  }

  function clearSubagentRoster() {
    subagentRequestSeq.current += 1;
    setSubagents([]);
    setSelectedSubagent(null);
  }

  // A live turn's roster comes from the host's persisted subagent rows, so a
  // reload and the Activity page read the same state. A failed background
  // read keeps the last roster; the turn poll and Activity own visible errors.
  // Only the newest read applies: a poll that started before a row settled
  // must not overwrite the settle read.
  async function refreshSubagents(threadId: string) {
    if (!isCurrentThreadTarget(threadId)) return;
    const seq = ++subagentRequestSeq.current;
    try {
      const page = await request<{ subagents: Subagent[] }>("subagents", {
        thread: threadId,
      });
      if (seq !== subagentRequestSeq.current) return;
      if (!isCurrentThreadTarget(threadId)) return;
      applySubagents(page.subagents);
    } catch {
      // Keep the last roster on screen.
    }
  }

  async function refreshActivity(
    threadId: string | null | undefined = viewRef.current.threadId,
  ) {
    const targetId = threadId ?? null;
    if (!isCurrentThreadTarget(targetId)) return;
    const key = panelLoadKey(targetId, "");
    const subagentSeq = ++subagentRequestSeq.current;
    const requestId = activityLoad.begin(key);
    try {
      const threadArgs = targetId ? { thread: targetId } : {};
      const [subagentPage, runPage, auditPage] = await Promise.all([
        request<{ subagents: Subagent[] }>("subagents", threadArgs),
        request<{ runs: OrchestrationRun[] }>("orchestration-runs", { limit: 10 }),
        request<{ events: AuditEvent[] }>("audit", { limit: 50, ...threadArgs }),
      ]);
      if (!activityLoad.isCurrent(requestId)) return;
      if (!isCurrentThreadTarget(targetId)) {
        activityLoad.cancel(requestId);
        return;
      }
      if (subagentSeq === subagentRequestSeq.current) {
        applySubagents(subagentPage.subagents);
      }
      setRuns(runPage.runs);
      setAuditEvents(auditPage.events);
      activityLoad.ok(requestId);
    } catch (caught) {
      if (!activityLoad.isCurrent(requestId)) return;
      if (!isCurrentThreadTarget(targetId)) {
        activityLoad.cancel(requestId);
        return;
      }
      activityLoad.fail(requestId, String(caught));
    }
  }

  async function refreshInteractions(
    threadId: string,
    waitForConfirmation = false,
  ): Promise<InteractionRosterOutcome> {
    const started = interactionAnswer.beginRoster(threadId, waitForConfirmation);
    if (!started.request) {
      return started.wait ?? { kind: "queued" };
    }
    const rosterRequest = started.request;
    let outcome: InteractionRosterOutcome = { kind: "cancelled" };
    try {
      const [approvalPage, questionPage] = await Promise.all([
        request<{ approvals: Approval[] }>("approvals", { thread: threadId }),
        request<{ questions: QuestionRequest[] }>("questions", { thread: threadId }),
      ]);
      if (!interactionAnswer.isRosterCurrent(rosterRequest, viewRef.current.threadId)) {
        return outcome;
      }
      setApprovals(approvalPage.approvals);
      setQuestions(questionPage.questions);
      const keys = [
        ...approvalPage.approvals.map((approval) =>
          interactionAnswerKeyFor("approval", approval.request_id),
        ),
        ...questionPage.questions.map((question) =>
          interactionAnswerKeyFor("question", question.request_id),
        ),
      ];
      interactionAnswer.prune(keys);
      const signature = `${approvalPage.approvals.length}:${questionPage.questions.length}`;
      if (signature !== interactionSignature.current) {
        interactionSignature.current = signature;
        void refreshThreads();
      }
      const background = await workspaceInBackground(chrome.tabs, chrome.windows);
      if (!interactionAnswer.isRosterCurrent(rosterRequest, viewRef.current.threadId)) {
        return outcome;
      }
      if (notificationsEnabled) {
        notifyNewInteractions(
          chrome.notifications,
          chrome.runtime.getURL("icons/icon-128.png"),
          seenInteractions.current,
          approvalPage.approvals,
          questionPage.questions,
          background,
        );
      }
      outcome = { kind: "fresh", keys };
      return outcome;
    } catch (caught) {
      const detail = String(caught);
      outcome = { kind: "failed", detail };
      if (
        !waitForConfirmation &&
        !interactionAnswer.hasRosterWaiter(rosterRequest.threadId) &&
        interactionAnswer.isRosterCurrent(rosterRequest, viewRef.current.threadId)
      ) {
        setError(detail);
      }
      return outcome;
    } finally {
      const next = interactionAnswer.finishRoster(rosterRequest);
      interactionAnswer.settleRoster(
        rosterRequest.threadId,
        rosterRequest.requestId,
        outcome,
      );
      if (next !== null) void refreshInteractions(next);
    }
  }

  async function sendInteractionAnswer(payload: InteractionAnswerPayload) {
    const key = interactionAnswerKey(payload);
    const requestId = interactionAnswer.begin(payload);
    if (requestId === null) return;
    setError(null);
    try {
      await request(interactionAnswerCommand(payload), interactionAnswerArgs(payload));
      if (!interactionAnswer.isCurrent(key, requestId)) return;
      if (payload.kind === "question") {
        setAnswers((current) => {
          if (current[payload.requestId] === undefined) return current;
          const next = { ...current };
          delete next[payload.requestId];
          return next;
        });
      }
      const activeThread = viewRef.current.threadId;
      if (!activeThread) {
        interactionAnswer.done(key, requestId);
        return;
      }
      const roster = await refreshInteractions(activeThread, true);
      if (!interactionAnswer.isCurrent(key, requestId)) return;
      const confirmation = interactionAnswerAfterRoster(roster, key);
      if (confirmation.kind === "done") {
        interactionAnswer.done(key, requestId);
      } else if (confirmation.kind === "failed") {
        interactionAnswer.fail(key, requestId, confirmation.detail);
      }
    } catch (caught) {
      interactionAnswer.fail(key, requestId, String(caught));
    }
  }

  function respondApproval(approval: Approval, choice: string) {
    void sendInteractionAnswer(
      approvalAnswerPayload(approval.request_id, choice, crypto.randomUUID()),
    );
  }

  function updateQuestionDraft(
    requestId: string,
    promptId: string,
    update: (draft: QuestionDraft | undefined) => QuestionDraft,
  ) {
    interactionAnswer.clearFailure(interactionAnswerKeyFor("question", requestId));
    setAnswers((current) => ({
      ...current,
      [requestId]: {
        ...current[requestId],
        [promptId]: update(current[requestId]?.[promptId]),
      },
    }));
  }

  function submitAnswers(question: QuestionRequest) {
    const payload = questionAnswerPayload(
      question,
      answers[question.request_id] ?? {},
      crypto.randomUUID(),
    );
    if (!payload) return;
    void sendInteractionAnswer(payload);
  }

  function retryInteractionAnswer(
    kind: InteractionAnswerPayload["kind"],
    requestId: string,
  ) {
    const failure =
      interactionAnswer.state.failures[interactionAnswerKeyFor(kind, requestId)];
    if (!failure) return;
    void sendInteractionAnswer(failure.payload);
  }

  async function refreshRetryable(threadId: string) {
    try {
      const result = await request<{ turns: RetryableTurn[] }>("retryable", {
        thread: threadId,
      });
      setRetryable(result.turns);
      return result.turns;
    } catch (caught) {
      setError(String(caught));
      return [];
    }
  }

  function retryTurn(turn: number) {
    if (!thread) return;
    const payload: RetryPayload = {
      kind: "retry",
      threadId: thread.id,
      turn,
      idempotencyKey: crypto.randomUUID(),
    };
    const requestId = startTurnControl(payload);
    if (requestId === null) return;
    void runRetry(payload, requestId);
  }

  async function loadSessions() {
    const requestId = sessionLoad.beginList();
    try {
      const result = await request<{ sessions: SessionSummary[] }>("sessions", {});
      if (!sessionLoad.isListCurrent(requestId)) return;
      setSessions(result.sessions);
      sessionLoad.listLoaded(requestId);
    } catch (caught) {
      if (!sessionLoad.isListCurrent(requestId)) return;
      sessionLoad.listFailed(requestId, errorText(caught));
    }
  }

  function resumeLocalSession() {
    if (firstRunLanding) dismissProviderOnboarding();
    setSidebarOpen(true);
    void chrome.storage.local.set({ sidebarOpen: true });
    sessionLoad.openResume();
    void loadSessions();
  }

  async function resumeSession(session: SessionSummary, fromResume = false) {
    const requestId = sessionLoad.beginImport(sessionKey(session), fromResume);
    if (requestId === null) return;
    try {
      const result = await request<{ thread: Thread }>("session-import", {
        provider: session.provider,
        session_id: session.native_session_id,
        cwd: cwd || undefined,
      });
      if (!sessionLoad.isImportCurrent(requestId)) return;
      sessionLoad.importDone(requestId);
      openThread({
        id: result.thread.id,
        title: result.thread.title,
        cwd: result.thread.cwd,
        provider: result.thread.provider,
        model: result.thread.model ?? null,
        effort: result.thread.effort ?? null,
        running_turns: 0,
        archived: false,
      });
      void loadSessions();
      await refreshThreads();
    } catch (caught) {
      if (!sessionLoad.isImportCurrent(requestId)) return;
      sessionLoad.importFailed(requestId, errorText(caught));
    }
  }

  async function deleteQueued(queueId: number) {
    if (!thread) return;
    const key = queueEntryKey(queueId);
    const requestId = queueActions.begin(key, "delete");
    if (requestId === null) return;
    setError(null);
    try {
      await request("queue-delete", {
        thread: thread.id,
        id: queueId,
        idempotency_key: crypto.randomUUID(),
      });
      if (!queueActions.isCurrent(key, requestId)) return;
      if (editingQueueId === queueId) {
        setEditingQueueId(null);
        setEditingQueueText("");
      }
      queueActions.done(key, requestId);
      await refreshQueue(thread.id);
    } catch (caught) {
      if (queueActions.isCurrent(key, requestId)) {
        queueActions.fail(key, requestId, "delete", String(caught));
      }
    }
  }

  async function saveQueuedEdit(entry: { id: number; text: string }) {
    if (!thread) return;
    const trimmed = editingQueueText.trim();
    if (!trimmed) return;
    const key = queueEntryKey(entry.id);
    const requestId = queueActions.begin(key, "edit");
    if (requestId === null) return;
    setError(null);
    try {
      const quote = replyQuoteOf(entry.text);
      const base = quote?.rest ?? entry.text;
      const saved = withTabContexts(trimmed, splitTabContexts(base).blocks);
      await request<QueueEditResult>("queue-edit", {
        thread: thread.id,
        id: entry.id,
        text: quote ? withReplyQuote(saved, quote, agentLabelFor(selected)) : saved,
        idempotency_key: crypto.randomUUID(),
      });
      if (!queueActions.isCurrent(key, requestId)) return;
      setEditingQueueId(null);
      setEditingQueueText("");
      queueActions.done(key, requestId);
      await refreshQueue(thread.id);
    } catch (caught) {
      if (queueActions.isCurrent(key, requestId)) {
        queueActions.fail(key, requestId, "edit", String(caught));
      }
    }
  }

  async function refreshChecks(
    targetCwd = viewRef.current.cwd,
    targetThreadId = viewRef.current.threadId,
  ) {
    const cleanCwd = targetCwd.trim();
    const key = panelLoadKey(targetThreadId, cleanCwd);
    if (!isCurrentPanelKey(key)) return;
    const requestId = checksLoad.begin(key);
    try {
      const args: Record<string, unknown> = {};
      if (targetThreadId) args.thread = targetThreadId;
      else if (cleanCwd) args.cwd = cleanCwd;
      const report = await request<GitChecksReport>("git-checks", args);
      if (!checksLoad.isCurrent(requestId)) return;
      if (!isCurrentPanelKey(key)) {
        checksLoad.cancel(requestId);
        return;
      }
      setChecksReport(report);
      checksLoad.ok(requestId);
    } catch (caught) {
      if (!checksLoad.isCurrent(requestId)) return;
      if (!isCurrentPanelKey(key)) {
        checksLoad.cancel(requestId);
        return;
      }
      checksLoad.fail(requestId, String(caught));
    }
  }

  async function runGitCommit(
    replay?: Extract<GitActionPayload, { kind: "commit" }>,
  ) {
    const payload = replay ?? {
      kind: "commit" as const,
      message: commitMessage.trim(),
      mode: commitMode,
    };
    if (!payload.message.trim()) return;
    const requestId = gitActions.begin(payload);
    if (requestId === null) return;
    try {
      const args: Record<string, unknown> = {
        message: payload.message,
        mode: payload.mode,
      };
      if (thread?.id) args.thread = thread.id;
      else if (cwd.trim()) args.cwd = cwd.trim();
      const outcome = await request<GitCommitResult>("git-commit", args);
      if (!gitActions.isCurrent("commit", requestId)) return;
      const shortSha = outcome.sha.slice(0, 7);
      const noun = outcome.files === 1 ? "file" : "files";
      gitActions.done("commit", requestId, {
        kind: "text",
        message: `Committed ${shortSha} on ${outcome.branch} (${outcome.files} ${noun})`,
      });
      setCommitMessage("");
      if (thread?.id) void refreshChanges(thread.id);
      void refreshGitWorkflowStatus();
      if (rightPanelOpen && rightPanelTab === "checks") void refreshChecks();
    } catch (caught) {
      if (gitActions.isCurrent("commit", requestId)) {
        gitActions.fail("commit", requestId, String(caught));
      }
    }
  }

  async function refreshGitWorkflowStatus(
    targetCwd = viewRef.current.cwd,
    targetThreadId = viewRef.current.threadId,
  ) {
    const cleanCwd = targetCwd.trim();
    const key = panelLoadKey(targetThreadId, cleanCwd);
    if (!isCurrentPanelKey(key)) return;
    const requestId = gitWorkflowLoad.begin(key);
    try {
      const args: Record<string, unknown> = {};
      if (targetThreadId) args.thread = targetThreadId;
      else if (cleanCwd) args.cwd = cleanCwd;
      const status = await request<GitWorkflowStatus>("git-workflow-status", args);
      if (!gitWorkflowLoad.isCurrent(requestId)) return;
      if (!isCurrentPanelKey(key)) {
        gitWorkflowLoad.cancel(requestId);
        return;
      }
      setGitWorkflowStatus(status);
      gitWorkflowLoad.ok(requestId);
      if (
        status.push_targets.length > 0 &&
        !status.push_targets.some((entry) => entry.remote === pushRemote)
      ) {
        setPushRemote(status.push_targets[0]!.remote);
      }
    } catch (caught) {
      if (!gitWorkflowLoad.isCurrent(requestId)) return;
      if (!isCurrentPanelKey(key)) {
        gitWorkflowLoad.cancel(requestId);
        return;
      }
      gitWorkflowLoad.fail(requestId, String(caught));
    }
  }

  async function refreshBranches(query = "", targetCwd = (thread?.cwd ?? cwd).trim()) {
    if (!thread?.id && !targetCwd) return;
    const requestId = branchListLoad.begin();
    branchListRetry.current = { query, cwd: targetCwd };
    try {
      const args: Record<string, unknown> = {};
      if (thread?.id) args.thread = thread.id;
      else args.cwd = targetCwd;
      if (query.trim()) args.query = query.trim();
      const list = await request<GitBranchList>("git-branches", args);
      if (!branchListLoad.isCurrent(requestId)) return;
      setBranchList(list);
      if (list.error) branchListLoad.fail(requestId, list.error);
      else branchListLoad.ok(requestId);
    } catch (caught) {
      if (!branchListLoad.isCurrent(requestId)) return;
      branchListLoad.fail(requestId, String(caught));
    }
  }

  function retryBranchList() {
    void refreshBranches(branchListRetry.current.query, branchListRetry.current.cwd);
  }

  async function runBranchSwitch(payload: BranchSwitchPayload) {
    const requestId = branchSwitch.begin(payload);
    if (requestId === null) return;
    try {
      const args: Record<string, unknown> = { branch: payload.branch };
      if (payload.create) args.create = true;
      if (payload.startPoint) args.start_point = payload.startPoint;
      if (thread?.id) args.thread = thread.id;
      else if (cwd.trim()) args.cwd = cwd.trim();
      const result = await request<GitSwitchResult>("git-switch-branch", args);
      if (!branchSwitch.isCurrent(requestId)) return;
      branchSwitch.done(requestId);
      setTurnNotice(branchSwitchNotice(result));
      setBranchOpen(false);
      void refreshBranches("", thread?.cwd ?? cwd);
      void refreshWorktrees();
      if (thread?.id) void refreshChanges(thread.id);
      else void refreshGitWorkflowStatus();
    } catch (caught) {
      if (branchSwitch.isCurrent(requestId)) {
        branchSwitch.fail(requestId, String(caught));
      }
    }
  }

  function switchBranch(row: BranchRow) {
    const payload = branchSwitchPayload(row);
    if (payload === null) return;
    void runBranchSwitch(payload);
  }

  /// Replays the switch that failed, using the exact payload the user chose
  /// rather than re-deriving it from the current branch list.
  function retryBranchSwitch() {
    const retry = branchSwitchView(branchSwitch.state).retry;
    if (retry === null) return;
    void runBranchSwitch(retry);
  }

  async function runGitPush(replay?: Extract<GitActionPayload, { kind: "push" }>) {
    const payload = replay ?? {
      kind: "push" as const,
      remote: pushRemote.trim() || "origin",
    };
    const requestId = gitActions.begin(payload);
    if (requestId === null) return;
    try {
      const args: Record<string, unknown> = { remote: payload.remote };
      if (thread?.id) args.thread = thread.id;
      else if (cwd.trim()) args.cwd = cwd.trim();
      const outcome = await request<GitPushResult>("git-push", args);
      if (!gitActions.isCurrent("push", requestId)) return;
      gitActions.done("push", requestId, {
        kind: "text",
        message: `Pushed ${outcome.branch} to ${outcome.remote}/${outcome.remote_branch}`,
      });
      void refreshGitWorkflowStatus();
    } catch (caught) {
      if (gitActions.isCurrent("push", requestId)) {
        gitActions.fail("push", requestId, String(caught));
      }
    }
  }

  async function runGitPrCreate(
    replay?: Extract<GitActionPayload, { kind: "pr-create" }>,
  ) {
    const payload = replay ?? {
      kind: "pr-create" as const,
      title: prTitle.trim(),
    };
    const requestId = gitActions.begin(payload);
    if (requestId === null) return;
    try {
      const args: Record<string, unknown> = {};
      if (payload.title) args.title = payload.title;
      if (thread?.id) args.thread = thread.id;
      else if (cwd.trim()) args.cwd = cwd.trim();
      const outcome = await request<GitPrCreateResult>("git-pr-create", args);
      if (!gitActions.isCurrent("pr-create", requestId)) return;
      gitActions.done("pr-create", requestId, { kind: "pr", result: outcome });
      setPrTitle("");
      void refreshGitWorkflowStatus();
      void refreshChecks();
    } catch (caught) {
      if (gitActions.isCurrent("pr-create", requestId)) {
        gitActions.fail("pr-create", requestId, String(caught));
      }
    }
  }

  async function runGitPrReview(
    replay?: Extract<GitActionPayload, { kind: "pr-review" }>,
  ) {
    const payload = replay ?? {
      kind: "pr-review" as const,
      action: prReviewAction,
      body: prReviewBody.trim(),
    };
    if (!canSubmitPrReview(payload.action, payload.body, false)) return;
    const requestId = gitActions.begin(payload);
    if (requestId === null) return;
    try {
      const args: Record<string, unknown> = { action: payload.action };
      if (payload.body) args.body = payload.body;
      if (thread?.id) args.thread = thread.id;
      else if (cwd.trim()) args.cwd = cwd.trim();
      const outcome = await request<GitPrReviewResult>("git-pr-review", args);
      if (!gitActions.isCurrent("pr-review", requestId)) return;
      gitActions.done("pr-review", requestId, {
        kind: "text",
        message: `Submitted ${outcome.action} review on #${outcome.number}`,
      });
      setPrReviewBody("");
      void refreshChecks();
    } catch (caught) {
      if (gitActions.isCurrent("pr-review", requestId)) {
        gitActions.fail("pr-review", requestId, String(caught));
      }
    }
  }

  async function runGitPrMerge(
    replay?: Extract<GitActionPayload, { kind: "pr-merge" }>,
  ) {
    const payload = replay ?? {
      kind: "pr-merge" as const,
      method: prMergeMethod,
    };
    if (!canMergePr(checksReport?.pr ?? null, false)) return;
    const requestId = gitActions.begin(payload);
    if (requestId === null) return;
    try {
      const args: Record<string, unknown> = { method: payload.method };
      if (thread?.id) args.thread = thread.id;
      else if (cwd.trim()) args.cwd = cwd.trim();
      const outcome = await request<GitPrMergeResult>("git-pr-merge", args);
      if (!gitActions.isCurrent("pr-merge", requestId)) return;
      gitActions.done("pr-merge", requestId, {
        kind: "text",
        message: `Merged #${outcome.number} (${outcome.method})`,
      });
      void refreshChecks();
      void refreshGitWorkflowStatus();
    } catch (caught) {
      if (gitActions.isCurrent("pr-merge", requestId)) {
        gitActions.fail("pr-merge", requestId, String(caught));
      }
    }
  }

  /// Replays the exact payload of a failed git workflow action so Try again
  /// sends what the user confirmed rather than whatever the form shows now.
  function retryGitAction(kind: GitActionKind) {
    const payload = gitActions.retryPayload(kind);
    if (!payload) return;
    switch (payload.kind) {
      case "commit":
        void runGitCommit(payload);
        return;
      case "push":
        void runGitPush(payload);
        return;
      case "pr-create":
        void runGitPrCreate(payload);
        return;
      case "pr-review":
        void runGitPrReview(payload);
        return;
      case "pr-merge":
        void runGitPrMerge(payload);
        return;
    }
  }

  async function clearQueue() {
    if (!thread) return;
    const requestId = queueActions.begin(QUEUE_PAGE_KEY, "clear");
    if (requestId === null) return;
    setError(null);
    try {
      await request("queue-clear", {
        thread: thread.id,
        idempotency_key: crypto.randomUUID(),
      });
      if (!queueActions.isCurrent(QUEUE_PAGE_KEY, requestId)) return;
      setEditingQueueId(null);
      setEditingQueueText("");
      queueActions.done(QUEUE_PAGE_KEY, requestId);
      await refreshQueue(thread.id);
    } catch (caught) {
      if (queueActions.isCurrent(QUEUE_PAGE_KEY, requestId)) {
        queueActions.fail(QUEUE_PAGE_KEY, requestId, "clear", String(caught));
      }
    }
  }

  /// Replays the queue action that failed on this row or the Clear button,
  /// using the action the user asked for rather than whatever the row shows
  /// now.
  function retryQueueAction(key: string) {
    const failed = queueActionRow(queueActions.state, key).retryAction;
    if (failed === null) return;
    if (failed === "clear") {
      void clearQueue();
      return;
    }
    const entryId = Number(key.slice("entry:".length));
    const entry = queue.find((item) => item.id === entryId);
    if (!entry) return;
    if (failed === "delete") {
      void deleteQueued(entry.id);
      return;
    }
    void saveQueuedEdit(entry);
  }

  function togglePin(threadId: string) {
    setPinnedThreads((current) => {
      const next = current.includes(threadId)
        ? current.filter((id) => id !== threadId)
        : [...current, threadId];
      void chrome.storage.local.set({ pinnedThreads: next });
      return next;
    });
  }

  function toggleProjectGroup(cwd: string) {
    setCollapsedProjects((current) =>
      current.includes(cwd)
        ? current.filter((entry) => entry !== cwd)
        : [...current, cwd],
    );
  }

  function hideProjectFromSidebar(cwd: string) {
    if (!cwd.trim()) return;
    setHiddenProjects((current) => {
      const next = hideProject(current, cwd);
      void chrome.storage.local.set({ hiddenProjects: next });
      return next;
    });
  }

  function showProjectInSidebar(cwd: string) {
    if (!cwd.trim()) return;
    setHiddenProjects((current) => {
      const next = showProject(current, cwd);
      void chrome.storage.local.set({ hiddenProjects: next });
      return next;
    });
    setCollapsedProjects((current) => current.filter((entry) => entry !== cwd));
  }

  function cycleThread(delta: number) {
    if (threads.length === 0) return;
    const index = threads.findIndex((entry) => entry.id === thread?.id);
    const next = index < 0 ? 0 : (index + delta + threads.length) % threads.length;
    const summary = threads[next];
    if (summary) openThread(summary);
  }

  function openThreadAt(index: number) {
    const summary = threads[index];
    if (summary) openThread(summary);
  }

  function popOut() {
    void chrome.windows.create({
      url: chrome.runtime.getURL("workspace.html"),
      type: "normal",
    });
  }

  function toggleSessionSettings() {
    setSessionSettingsOpen((current) => {
      const next = !current;
      void chrome.storage.local.set({ sessionSettingsOpen: next });
      return next;
    });
  }
  function toggleSidebar() {
    captureScrollAnchor();
    setSidebarOpen((current) => {
      const next = !current;
      void chrome.storage.local.set({ sidebarOpen: next });
      return next;
    });
  }

  /// Settles or restores one sidebar row through the per-row archive machine:
  /// a repeat click on the row that is working is dropped, another row can
  /// settle at the same time, a failure shows under its own row with Try
  /// again, and the workspace clears only when the archived thread is still
  /// the one on screen when the reply lands.
  async function setThreadArchived(entry: ThreadSummary, archived: boolean) {
    const requestId = threadArchive.begin(entry.id, archived);
    if (requestId === null) return;
    try {
      await request(archived ? "thread-archive" : "thread-unarchive", {
        thread: entry.id,
      });
      if (threadArchive.isCurrent(entry.id, requestId)) {
        threadArchive.done(entry.id, requestId);
        if (archived) setSettledOpen(true);
      }
      if (archived && activeThreadIdRef.current === entry.id) {
        resetThread(threadProjectRoot(entry));
      }
      await refreshThreads();
    } catch (caught) {
      threadArchive.fail(entry.id, requestId, String(caught));
    }
  }

  function focusAfterDelete() {
    const newThread = document.querySelector<HTMLButtonElement>(
      '[data-action="new-thread"]',
    );
    if (newThread) {
      newThread.focus();
      return;
    }
    document.querySelector<HTMLTextAreaElement>('textarea[name="prompt"]')?.focus();
  }

  function focusAfterDeleteCancel() {
    const prompt = document.querySelector<HTMLTextAreaElement>(
      'textarea[name="prompt"]',
    );
    if (prompt) {
      prompt.focus();
      return;
    }
    focusAfterDelete();
  }

  function openThreadDelete(entry: ThreadSummary, opener?: HTMLElement | null) {
    const active = document.activeElement;
    const nextOpener = opener ?? (active instanceof HTMLElement ? active : null);
    if (!threadDelete.open(entry)) return;
    threadDeleteReturnFocus.current = nextOpener;
  }

  function closeThreadDelete(restoreFocus = true) {
    if (!threadDelete.cancel()) return;
    if (!restoreFocus) return;
    requestAnimationFrame(() => {
      const opener = threadDeleteReturnFocus.current;
      threadDeleteReturnFocus.current = null;
      const active = document.activeElement;
      // A keyboard user can open the command palette before this frame runs.
      // Never pull focus away from a control that already moved on.
      if (
        active instanceof HTMLElement &&
        active !== document.body &&
        active !== document.documentElement &&
        active.isConnected
      ) {
        return;
      }
      if (opener?.isConnected) opener.focus();
      else focusAfterDeleteCancel();
    });
  }

  function openThreadDeleteForActive() {
    if (!thread) {
      setError("Choose or start a thread before deleting it");
      return;
    }
    const summary: ThreadSummary =
      threads.find((entry) => entry.id === thread.id) ?? {
        id: thread.id,
        title: thread.title,
        cwd: thread.cwd,
        provider: thread.provider,
        model: thread.model,
        effort: thread.effort,
        permission_mode: thread.permission_mode,
        running_turns: turnRunning ? 1 : 0,
        archived: false,
      };
    const active = document.activeElement;
    openThreadDelete(
      summary,
      active instanceof HTMLElement ? active : null,
    );
  }

  function forgetDeletedThreads(ids: readonly string[]) {
    const deleted = new Set(ids);
    setPinnedThreads((current) => {
      const next = current.filter((id) => !deleted.has(id));
      if (next.length === current.length) return current;
      void chrome.storage.local.set({ pinnedThreads: next });
      return next;
    });
    setDrafts((current) => {
      let changed = false;
      const next = { ...current };
      for (const id of deleted) {
        if (id in next) {
          delete next[id];
          changed = true;
        }
      }
      if (!changed) return current;
      void chrome.storage.local.set({ drafts: next });
      return next;
    });
    if (sideThread && deleted.has(sideThread.id)) {
      sideChat.threadDeleted(sideThread.id);
      setSideThread(null);
      setSideMessages([]);
      setRightPanelTab("agents");
    }
    if (thread && deleted.has(thread.id)) {
      const neighbor = neighborThreadAfterDelete(threads, ids, thread.id);
      if (neighbor) {
        openThread(neighbor, false);
        window.history.replaceState({ batonThread: neighbor.id }, "");
      } else {
        resetThread(threadProjectRoot(thread));
        window.history.replaceState({ batonThread: null }, "");
      }
    }
  }

  async function confirmThreadDelete() {
    const target = threadDelete.state.target;
    if (!target) return;
    const current = threads.find((entry) => entry.id === target.id) ?? target;
    const running =
      current.running_turns > 0 || (thread?.id === target.id && turnRunning);
    const requestId = threadDelete.begin(running);
    if (requestId === null) return;
    try {
      if (running) {
        await request<InterruptResult>("interrupt", {
          thread: target.id,
          idempotency_key: crypto.randomUUID(),
        });
        if (!threadDelete.isCurrent(requestId)) return;
        const outcome = await awaitThreadIdle(async () => {
          const listed = await request<{ threads: ThreadSummary[] }>("threads", {
            include_archived: true,
          });
          return listed.threads;
        }, target.id);
        if (!threadDelete.isCurrent(requestId)) return;
        if (outcome === "timeout") {
          threadDelete.fail(
            requestId,
            "The turn did not stop in time. Wait a moment and try again.",
          );
          void refreshThreads();
          return;
        }
        if (outcome === "gone") {
          threadDelete.gone(requestId);
          forgetDeletedThreads([target.id]);
          void refreshThreads();
          requestAnimationFrame(focusAfterDelete);
          return;
        }
        threadDelete.stoppingDone(requestId);
        if (!threadDelete.isCurrent(requestId)) return;
      }
      const result = await request<{
        thread_id: string;
        deleted: boolean;
        deleted_threads?: string[];
      }>("thread-delete", { thread: target.id });
      if (!threadDelete.isCurrent(requestId)) return;
      const deletedIds =
        Array.isArray(result.deleted_threads) && result.deleted_threads.length > 0
          ? result.deleted_threads
          : [target.id];
      threadDelete.done(requestId);
      forgetDeletedThreads(deletedIds);
      await refreshThreads();
      requestAnimationFrame(focusAfterDelete);
    } catch (caught) {
      if (!threadDelete.isCurrent(requestId)) return;
      const message = errorText(caught);
      if (isThreadGoneError(message)) {
        threadDelete.gone(requestId);
        forgetDeletedThreads([target.id]);
        await refreshThreads();
        requestAnimationFrame(focusAfterDelete);
        return;
      }
      threadDelete.fail(requestId, message);
      void refreshThreads();
    }
  }

  function resetThread(projectOverride?: string, cwdOverride?: string) {
    clearSubagentRoster();
    rejectionSeq.current = 0;
    pendingSubmit.current = null;
    setViewTarget(null, cwdOverride ?? cwd);
    resetPanelData();
    setThread(null);
    setGoalMenuOpen(false);
    setDraftPermission("default");
    setAttachments([]);
    setMessages([]);
    transcriptLoad.reset();
    setLive("");
    setLiveReasoning("");
    setPrompt(drafts.new ?? "");
    setQueue([]);
    setEditingQueueId(null);
    setEditingQueueText("");
    setRetryable([]);
    activeThreadIdRef.current = null;
    newDraftSlotRef.current = NEW_THREAD_DRAFT_KEY;
    composerSend.reset();
    applyTurnPoll(stopTurnPoll(turnPollRef.current));
    setTurnStartedAt(null);
    setTurnNotice(null);
    if (projectOverride) setProjectRootHint(projectOverride);
    const settings = projectSettings[(projectOverride ?? projectKey).trim()];
    const harnessId =
      launchDefaults.harness &&
      harnesses.some((harness) => harness.id === launchDefaults.harness)
        ? launchDefaults.harness
        : selected;
    const harness = harnesses.find((entry) => entry.id === harnessId);
    const harnessProfile =
      profileCatalog?.providers.find((entry) => entry.id === harnessId)?.active ??
      harness?.profile ??
      "default";
    const remembered =
      harnessSelections.current[composerSelectionKey(harnessId, harnessProfile)];
    const preferredModel =
      settings?.model || launchDefaults.model || remembered?.model || "";
    const preferredEffort =
      settings?.effort || launchDefaults.effort || remembered?.effort || "";
    if (harness) {
      setSelected(harness.id);
      void loadHarness(
        harness,
        {
          model: preferredModel,
          effort: preferredEffort,
        },
        harnessProfile,
      );
    } else {
      if (preferredModel) setModel(preferredModel);
      if (preferredEffort) setEffort(preferredEffort);
    }
    void chrome.storage.local.remove("thread");
    document.querySelector<HTMLTextAreaElement>('textarea[name="prompt"]')?.focus();
  }

  async function runGitLoad(requestId: number) {
    const cwd = gitCwd.trim();
    try {
      const settings = await request<GitSettings>("git-settings", { cwd });
      if (!gitSettings.isCurrent(requestId)) return;
      gitSettings.loadDone(requestId);
      setGitForm({
        name: settings.name,
        email: settings.email,
        default_branch: settings.default_branch,
      });
    } catch (caught) {
      if (!gitSettings.isCurrent(requestId)) return;
      const message = String(caught);
      if (isGitNotRepositoryError(message)) gitSettings.loadUnavailable(requestId);
      else gitSettings.loadFailed(requestId, message);
    }
  }

  async function runGitSave(requestId: number, payload: GitSettingsValues) {
    try {
      const saved = await request<GitSettings>("git-settings-set", {
        cwd: gitCwd.trim(),
        name: payload.name,
        email: payload.email,
        default_branch: payload.default_branch,
      });
      if (!gitSettings.isCurrent(requestId)) return;
      gitSettings.saveDone(requestId);
      setGitForm({
        name: saved.name,
        email: saved.email,
        default_branch: saved.default_branch,
      });
    } catch (caught) {
      if (!gitSettings.isCurrent(requestId)) return;
      gitSettings.saveFailed(requestId, String(caught));
    }
  }

  function saveGitSettings() {
    const payload = {
      name: gitForm.name,
      email: gitForm.email,
      default_branch: gitForm.default_branch,
    };
    const requestId = gitSettings.beginSave(gitCwd, payload);
    if (requestId !== null) void runGitSave(requestId, payload);
  }

  function retryGitSettings() {
    if (gitView.retry === "load") {
      const requestId = gitSettings.retryLoad();
      if (requestId !== null) void runGitLoad(requestId);
      return;
    }
    if (gitView.retry === "save") {
      const retry = gitSettings.retrySave();
      if (retry !== null) void runGitSave(retry.requestId, retry.payload);
    }
  }

  async function saveLaunchDefaults() {
    const payload = {
      harness: launchForm.harness,
      model: launchForm.model.trim(),
      effort: launchForm.effort.trim(),
    };
    const requestId = launchSave.begin(LAUNCH_SAVE_KEY, payload);
    if (requestId === null) return;
    setLaunchDefaults(payload);
    try {
      await chrome.storage.local.set({ launchDefaults: payload });
      launchSave.done(requestId);
    } catch (caught) {
      launchSave.fail(requestId, errorText(caught));
    }
  }

  function retryLaunchSave() {
    const retry = launchSave.retry(LAUNCH_SAVE_KEY);
    if (retry === null) return;
    void (async () => {
      setLaunchDefaults(retry.payload);
      try {
        await chrome.storage.local.set({ launchDefaults: retry.payload });
        launchSave.done(retry.requestId);
      } catch (caught) {
        launchSave.fail(retry.requestId, errorText(caught));
      }
    })();
  }

  async function saveProjectSettings() {
    if (!projectKey) {
      setError("Open a project thread or enter a working directory first");
      return;
    }
    const payload = {
      name: projectForm.name.trim(),
      model: projectForm.model.trim(),
      effort: projectForm.effort.trim(),
    };
    const requestId = projectSave.begin(projectKey, payload);
    if (requestId === null) return;
    const next = { ...projectSettings, [projectKey]: payload };
    setProjectSettings(next);
    try {
      await chrome.storage.local.set({ projectSettings: next });
      projectSave.done(requestId);
    } catch (caught) {
      projectSave.fail(requestId, errorText(caught));
    }
  }

  function retryProjectSave() {
    const retry = projectSave.retry(projectKey);
    if (retry === null) return;
    void (async () => {
      const next = { ...projectSettings, [projectKey]: retry.payload };
      setProjectSettings(next);
      try {
        await chrome.storage.local.set({ projectSettings: next });
        projectSave.done(retry.requestId);
      } catch (caught) {
        projectSave.fail(retry.requestId, errorText(caught));
      }
    })();
  }

  function resolveAuthNotice(_notice: HarnessAuthNotice) {
    revealWorkspace("settings", "settings-accounts");
  }

  function toggleRailItem(id: string) {
    setRailHidden((current) => {
      const next = toggleRailHidden(current, id);
      void chrome.storage.local.set({ railHidden: next });
      return next;
    });
  }

  function setRailAutoHidePreference(next: boolean) {
    setRailAutoHide(next);
    void chrome.storage.local.set({ railAutoHide: next });
  }

  useEffect(() => {
    if (!railMenuOpen) return;
    const onPointer = (event: globalThis.PointerEvent) => {
      const target = event.target as Node;
      if (
        railCustomizeRef.current &&
        !railCustomizeRef.current.contains(target) &&
        !railMenuRef.current?.contains(target)
      ) {
        setRailMenuOpen(false);
      }
    };
    const onKey = (event: globalThis.KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      setRailMenuOpen(false);
      requestAnimationFrame(() =>
        document
          .querySelector<HTMLButtonElement>('[data-action="rail-customize"]')
          ?.focus(),
      );
    };
    document.addEventListener("pointerdown", onPointer);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onPointer);
      document.removeEventListener("keydown", onKey);
    };
  }, [railMenuOpen]);

  // The rail menu is portaled to the body so the auto-hide rail's transform
  // cannot trap it; clamp it to the viewport so lower items stay reachable.
  useLayoutEffect(() => {
    if (!railMenuOpen) {
      setRailMenuPosition(null);
      return;
    }
    const place = () => {
      const trigger = railCustomizeRef.current;
      const menu = railMenuRef.current;
      if (!trigger || !menu) return;
      const triggerRect = trigger.getBoundingClientRect();
      const menuRect = menu.getBoundingClientRect();
      const margin = 12;
      const maxLeft = Math.max(margin, window.innerWidth - menuRect.width - margin);
      const left = Math.min(Math.max(triggerRect.right + 10, margin), maxLeft);
      const centered = triggerRect.top + triggerRect.height / 2 - menuRect.height / 2;
      const maxTop = Math.max(margin, window.innerHeight - menuRect.height - margin);
      const top = Math.min(Math.max(centered, margin), maxTop);
      setRailMenuPosition((current) =>
        current && current.left === left && current.top === top ? current : { left, top },
      );
    };
    place();
    window.addEventListener("resize", place);
    window.addEventListener("scroll", place, true);
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(place);
    if (railMenuRef.current) observer?.observe(railMenuRef.current);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", place);
      window.removeEventListener("scroll", place, true);
    };
  }, [railMenuOpen]);

  useEffect(() => {
    if (!railMenuOpen) return;
    railMenuRef.current
      ?.querySelector<HTMLInputElement>('input[name="railVisible"]')
      ?.focus();
  }, [railMenuOpen]);

  function revealWorkspace(section: WorkspaceSection, target?: string) {
    setWorkspaceOpen(true);
    setWorkspaceSection(section);
    try {
      sessionStorage.setItem("batonWorkspaceOpen", "1");
    } catch {
      // Session storage can be unavailable in a restricted extension context.
    }
    if (target) {
      requestAnimationFrame(() =>
        document.getElementById(target)?.scrollIntoView({ block: "start" }),
      );
    }
  }

  function openWorkspace(target?: string) {
    revealWorkspace("threads", target);
    setSidebarOpen(true);
    void chrome.storage.local.set({ sidebarOpen: true });
  }

  function openThreads() {
    revealWorkspace("threads");
    setSidebarOpen(true);
    void chrome.storage.local.set({ sidebarOpen: true });
  }

  function startNewThread() {
    setWorkspaceOpen(true);
    setWorkspaceSection("threads");
    try {
      sessionStorage.setItem("batonWorkspaceOpen", "1");
    } catch {
      // Session storage can be unavailable in a restricted extension context.
    }
    setNewThreadOpen(true);
  }

  function startThreadIn(targetCwd: string, projectRoot?: string) {
    const next = targetCwd.trim();
    if (!next) return;
    const root = (projectRoot ?? next).trim();
    setNewThreadOpen(false);
    revealWorkspace("threads");
    setCwd(next);
    setDefaultCwd(next);
    void chrome.storage.local.set({ defaultCwd: next });
    resetThread(root, next);
    window.history.pushState({ batonThread: null }, "");
    void refreshThreads();
  }

  /// Loads the chooser's recent project list through one sequence. A stale
  /// reply never paints over a newer load, clears its spinner, or locks the
  /// chooser; only a current transport failure reaches the gate.
  function loadRecentProjects(
    options: { isActive?: () => boolean; lockChooser?: boolean } = {},
  ) {
    const isActive = options.isActive ?? (() => true);
    const lockChooser = options.lockChooser ?? true;
    const epoch = chooserGateRef.current.epoch;
    const requestId = projectListLoad.begin();
    void request<{ projects: ProjectListRow[] }>("project-list", { limit: 8 })
      .then((page) => {
        if (!isActive() || !projectListLoad.isCurrent(requestId)) return;
        projectListLoad.ok(requestId);
        setProjectList(page.projects);
      })
      .catch((caught) => {
        if (!isActive() || !projectListLoad.isCurrent(requestId)) return;
        const detail = String(caught);
        projectListLoad.fail(requestId, detail);
        if (lockChooser && isTransportError(detail)) {
          applyChooserGate({ type: "chooser-failed", detail, epoch });
        }
      });
  }

  type FolderPickOutcome =
    | { kind: "path"; path: string }
    | { kind: "cancelled" }
    | { kind: "error"; message: string }
    | { kind: "transport"; detail: string }
    | { kind: "stale" };

  /// Host folder pick: start the native picker and poll until it answers.
  /// The caller owns the busy state and passes the current-request check so a
  /// reply or poll that lands after the chooser left or another action
  /// started is dropped.
  async function runFolderPick(
    isCurrent: () => boolean,
  ): Promise<FolderPickOutcome> {
    let started: FolderPickStart;
    try {
      started = await request<FolderPickStart>("project-pick-folder", {});
    } catch (caught) {
      const detail = String(caught);
      return isTransportError(detail)
        ? { kind: "transport", detail }
        : { kind: "error", message: detail };
    }
    if (!isCurrent()) return { kind: "stale" };
    const deadline = Date.now() + 9 * 60 * 1000;
    for (;;) {
      await new Promise((resolve) => setTimeout(resolve, 250));
      if (!isCurrent()) return { kind: "stale" };
      let status: FolderPickStatus;
      try {
        status = await request<FolderPickStatus>("project-pick-status", {
          pick_id: started.pick_id,
        });
      } catch (caught) {
        const detail = String(caught);
        return isTransportError(detail)
          ? { kind: "transport", detail }
          : { kind: "error", message: detail };
      }
      if (!isCurrent()) return { kind: "stale" };
      if (status.state === "pending") {
        if (Date.now() > deadline) {
          return {
            kind: "error",
            message: "The folder picker did not answer in time.",
          };
        }
        continue;
      }
      if (status.state === "done") return { kind: "path", path: status.path };
      if (status.state === "cancelled") return { kind: "cancelled" };
      return {
        kind: "error",
        message: status.message ?? "The folder picker failed.",
      };
    }
  }

  function applyChosenProject(path: string) {
    setCwd(path);
    setDefaultCwd(path);
    setProjectRootHint(path);
    void chrome.storage.local.set({ defaultCwd: path });
    setProjectInput("");
    setProjectChoice(null);
    setProjectChoiceChecking(false);
    openWorkspace();
    void refreshThreads();
    loadRecentProjects({ lockChooser: false });
  }

  /// A transport failure locks the chooser through its helper gate and ends
  /// the action. When the gate drops the event (a recovery already advanced
  /// its epoch, or a probe is in flight) the chooser stays unlocked, so the
  /// failure stays on the action for one retry instead of disappearing. Any
  /// other failure keeps the chooser on the same input with the plain error
  /// and idle controls.
  function failChooserAction(requestId: number, detail: string, epoch: number) {
    if (!chooserActions.isCurrent(requestId)) return;
    if (isTransportError(detail)) {
      const gate = applyChooserGate({ type: "chooser-failed", detail, epoch });
      if (gate.phase === "blocked") {
        chooserActions.done(requestId);
      } else {
        chooserActions.fail(requestId, detail);
      }
      return;
    }
    chooserActions.fail(requestId, detail);
  }

  async function pickProjectFolder() {
    if (chooserLocked || chooserAction.busy) return;
    const requestId = chooserActions.begin("pick");
    if (requestId === null) return;
    const epoch = chooserGateRef.current.epoch;
    setProjectPreviewError(null);
    const outcome = await runFolderPick(() =>
      chooserActions.isCurrent(requestId),
    );
    if (outcome.kind === "stale") return;
    if (outcome.kind === "path") {
      if (!chooserActions.isCurrent(requestId)) return;
      chooserActions.done(requestId);
      setProjectInput(outcome.path);
    } else if (outcome.kind === "cancelled") {
      chooserActions.done(requestId);
    } else if (outcome.kind === "transport") {
      failChooserAction(requestId, outcome.detail, epoch);
    } else {
      failChooserAction(requestId, outcome.message, epoch);
    }
  }

  function reopenProjectChooser() {
    setWorkspaceOpen(false);
    setWorkspaceSection("threads");
    setProjectInput(cwd.trim() || defaultCwd || "");
    try {
      sessionStorage.removeItem("batonWorkspaceOpen");
    } catch {
      // Session storage can be unavailable in a restricted extension context.
    }
  }

  async function chooseProject() {
    const input = projectInput.trim();
    if (
      !input ||
      chooserAction.busy ||
      !projectChoiceState.canSubmit ||
      chooserLocked
    ) {
      return;
    }
    const requestId = chooserActions.begin("open");
    if (requestId === null) return;
    const epoch = chooserGateRef.current.epoch;
    setProjectPreviewError(null);
    try {
      const created = await request<ProjectCreateResult>("project-create", { input });
      if (!chooserActions.isCurrent(requestId)) return;
      chooserActions.done(requestId);
      applyChosenProject(created.path);
    } catch (caught) {
      failChooserAction(requestId, String(caught), epoch);
    }
  }

  async function startWithoutFolder() {
    if (chooserAction.busy || chooserLocked) return;
    const requestId = chooserActions.begin("scratch");
    if (requestId === null) return;
    const epoch = chooserGateRef.current.epoch;
    setProjectPreviewError(null);
    try {
      const created = await request<ProjectCreateResult>("project-scratch", {});
      if (!chooserActions.isCurrent(requestId)) return;
      chooserActions.done(requestId);
      applyChosenProject(created.path);
    } catch (caught) {
      failChooserAction(requestId, String(caught), epoch);
    }
  }

  async function pickDefaultCwd() {
    if (defaultCwdPicking) return;
    setDefaultCwdPicking(true);
    setDefaultCwdPickError(null);
    try {
      const outcome = await runFolderPick(() => true);
      if (outcome.kind === "path") setDefaultCwd(outcome.path);
      else if (outcome.kind === "transport") {
        setDefaultCwdPickError("Baton Helper is not responding.");
      } else if (outcome.kind === "error") {
        setDefaultCwdPickError(outcome.message);
      }
    } finally {
      setDefaultCwdPicking(false);
    }
  }

  function closePalette(restoreFocus: boolean) {
    setPaletteOpen(false);
    if (restoreFocus) {
      requestAnimationFrame(() => paletteReturnFocus.current?.focus());
    }
  }

  function runCommand(action: () => void) {
    paletteReturnFocus.current = null;
    setPaletteOpen(false);
    action();
  }

  function clampRightWidth(value: number) {
    return Math.min(760, Math.max(320, Math.round(value)));
  }

  function toggleRightPanel() {
    captureScrollAnchor();
    setSurfaceLauncherOpen(false);
    if (shellPanelOpen) {
      setRightPanelOpen(false);
      void chrome.storage.local.set({ rightPanelOpen: false });
      return;
    }
    if (firstRunLanding) dismissProviderOnboarding();
    setRightPanelOpen(true);
    void chrome.storage.local.set({ rightPanelOpen: true, rightPanelTab });
  }

  function openRightPanel(tab: RightTab) {
    captureScrollAnchor();
    if (firstRunLanding) dismissProviderOnboarding();
    setSurfaceLauncherOpen(false);
    setRightPanelTab(tab);
    setRightPanelOpen(true);
    void chrome.storage.local.set({ rightPanelTab: tab, rightPanelOpen: true });
  }

  function openTerminalPanel() {
    if (chooseProjectView) revealWorkspace("threads");
    if (!terminalOpen) {
      setTerminalOpen(true);
      void chrome.storage.local.set({ terminalOpen: true });
    }
    openRightPanel("terminal");
  }

  function openRightTab(tab: RightTab) {
    if (tab === "terminal") {
      openTerminalPanel();
      return;
    }
    openRightPanel(tab);
  }

  function openWorkerRun(runId: string) {
    setWorkerRunId(runId);
    setDismissedWorkerIds([]);
    openRightPanel("worker");
  }

  function closeWorkerRun() {
    setWorkerRunId(null);
    setDismissedWorkerIds([]);
    if (rightPanelTab === "worker") openRightPanel("files");
  }

  function dismissWorkerPane(taskId: string) {
    setDismissedWorkerIds((current) =>
      current.includes(taskId) ? current : [...current, taskId],
    );
  }

  function reopenWorkerPane(taskId: string) {
    setDismissedWorkerIds((current) => current.filter((id) => id !== taskId));
  }

  function markWorkerKeptOpen(taskId: string) {
    setRuns((current) =>
      current.map((run) => ({
        ...run,
        tasks: run.tasks.map((task) =>
          task.id === taskId
            ? {
                ...task,
                keep_open: true,
                auto_close: { kept: true, closes_at: null },
              }
            : task,
        ),
      })),
    );
    void refreshActivity();
  }

  function toggleTerminalPanel() {
    captureScrollAnchor();
    if (shellPanelOpen && rightPanelTab === "terminal") {
      setRightPanelOpen(false);
      void chrome.storage.local.set({ rightPanelOpen: false });
      return;
    }
    openTerminalPanel();
  }

  function rightTabKey(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    let next: number;
    if (event.key === "ArrowRight") next = (index + 1) % rightTabs.length;
    else if (event.key === "ArrowLeft") {
      next = (index - 1 + rightTabs.length) % rightTabs.length;
    } else if (event.key === "Home") {
      next = 0;
    } else if (event.key === "End") {
      next = rightTabs.length - 1;
    } else {
      return;
    }
    event.preventDefault();
    const tab = rightTabs[next];
    if (!tab) return;
    openRightTab(tab.id);
    const target = rightTabListRef.current?.querySelector<HTMLButtonElement>(
      `[data-right-tab="${tab.id}"]`,
    );
    target?.focus();
    target?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }

  useEffect(() => {
    if (!rightPanelOpen) return;
    rightTabListRef.current
      ?.querySelector<HTMLButtonElement>(`[data-right-tab="${rightPanelTab}"]`)
      ?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [rightPanelOpen, rightPanelTab]);

  function beginRightResize(event: PointerEvent<HTMLDivElement>) {
    event.preventDefault();
    const startX = event.clientX;
    const startWidth = rightPanelWidth;
    let latest = startWidth;
    const move = (moveEvent: globalThis.PointerEvent) => {
      latest = clampRightWidth(startWidth + (startX - moveEvent.clientX));
      setRightPanelWidth(latest);
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      void chrome.storage.local.set({ rightPanelWidth: latest });
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  }

  function rightResizeKey(event: KeyboardEvent<HTMLDivElement>) {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    event.preventDefault();
    const delta = event.key === "ArrowLeft" ? 16 : -16;
    const next = clampRightWidth(rightPanelWidth + delta);
    setRightPanelWidth(next);
    void chrome.storage.local.set({ rightPanelWidth: next });
  }

  function clampWidth(value: number) {
    return Math.min(480, Math.max(220, Math.round(value)));
  }

  function persistWidth(width: number) {
    void chrome.storage.local.set({ sidebarWidth: width });
  }

  function beginResize(event: PointerEvent<HTMLDivElement>) {
    event.preventDefault();
    const startX = event.clientX;
    const startWidth = sidebarWidth;
    let latest = startWidth;
    const move = (moveEvent: globalThis.PointerEvent) => {
      latest = clampWidth(startWidth + moveEvent.clientX - startX);
      setSidebarWidth(latest);
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      persistWidth(latest);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  }

  function resizeWithKey(event: KeyboardEvent<HTMLDivElement>) {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    event.preventDefault();
    const next = clampWidth(sidebarWidth + (event.key === "ArrowLeft" ? -16 : 16));
    setSidebarWidth(next);
    persistWidth(next);
  }

  function focusThreadAt(index: number) {
    const row = document.querySelector<HTMLButtonElement>(
      `[data-thread-index="${index}"]`,
    );
    row?.focus();
  }

  function threadKey(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      focusThreadAt(Math.min(index + 1, orderedThreads.length - 1));
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      focusThreadAt(Math.max(index - 1, 0));
    }
  }

  function openThread(summary: ThreadSummary, recordHistory = true) {
    setWorkspaceSection("threads");
    const next: Thread = {
      id: summary.id,
      title: summary.title,
      cwd: summary.cwd,
      project_root: summary.project_root ?? null,
      provider: summary.provider,
      model: summary.model ?? null,
      effort: summary.effort ?? null,
      permission_mode: summary.permission_mode ?? "default",
      goal: summary.goal ?? null,
      goal_paused: summary.goal_paused ?? false,
      goal_status: summary.goal_status ?? (summary.goal_paused ? "paused" : "active"),
      goal_started_at: summary.goal_started_at ?? null,
      goal_paused_at: summary.goal_paused_at ?? null,
      goal_checks: summary.goal_checks ?? 0,
      goal_last_check: summary.goal_last_check ?? null,
    };
    cursor.current = 0;
    rejectionSeq.current = 0;
    pendingSubmit.current = null;
    // Reopening the same thread rewinds the cursor, so a poll already in flight
    // must not append its old tail on top of the cleared transcript.
    setTranscriptGeneration((generation) => generation + 1);
    setMessages([]);
    transcriptLoad.open(summary.id);
    setLive("");
    setLiveReasoning("");
    setQueue([]);
    setEditingQueueId(null);
    setEditingQueueText("");
    activeThreadIdRef.current = summary.id;
    composerSend.reset();
    setGoalMenuOpen(false);
    setBranchOpen(false);
    setBranchList(null);
    branchListLoad.reset();
    branchListRetry.current = { query: "", cwd: "" };
    branchSwitch.reset();
    branchLoadedKey.current = "";
    setPrompt(drafts[summary.id] ?? "");
    applyTurnPoll(
      beginTurnPoll(turnPollRef.current, {
        now: Date.now(),
        expectingTurn: false,
        turnRunning: summary.running_turns > 0,
        newSession: true,
      }),
    );
    setTurnStartedAt(null);
    setTurnNotice(null);
    clearSubagentRoster();
    setViewTarget(next.id, next.cwd ?? cwd);
    resetPanelData();
    setThread(next);
    void chrome.storage.local.set({ thread: next });
    void refreshQueue(summary.id);
    void refreshSubagents(summary.id);
    void refreshRetryable(summary.id);
    void refreshInteractions(summary.id);
    void refreshChanges(summary.id);
    void refreshUsage(summary.id);
    void refreshWorktrees(summary.id);
    void applyThreadHarness(summary);
    if (recordHistory) {
      window.history.pushState({ batonThread: summary.id }, "");
    }
  }

  async function applyThreadHarness(summary: ThreadSummary) {
    const harness = harnesses.find((entry) => entry.id === summary.provider);
    if (!harness) return;
    setSelected(harness.id);
    const harnessProfile =
      profileCatalog?.providers.find((entry) => entry.id === harness.id)?.active ??
      harness.profile ??
      "default";
    const remembered =
      harnessSelections.current[composerSelectionKey(harness.id, harnessProfile)];
    await loadHarness(
      harness,
      {
        model: summary.model ?? remembered?.model,
        effort: summary.effort ?? remembered?.effort,
      },
      harnessProfile,
    );
  }

  async function openThreadById(threadId: string, recordHistory: boolean) {
    const existing = threads.find((entry) => entry.id === threadId);
    if (existing) {
      openThread(existing, recordHistory);
      return;
    }
    const requestId = transcriptLoad.resolve(threadId);
    const result = await fetchThreadList();
    if (!transcriptLoad.isCurrent(requestId)) return;
    if (!result.ok) {
      transcriptLoad.resolveFailed(requestId);
      setError(result.error);
      return;
    }
    const summary = result.threads.find((entry) => entry.id === threadId);
    if (!summary) {
      const message = "The history thread is no longer available";
      transcriptLoad.resolveFailed(requestId);
      setError(message);
      return;
    }
    openThread(summary, recordHistory);
  }

  async function openSideThread(summary: ThreadSummary) {
    setSideThread(summary);
    setSideMessages([]);
    setRightPanelTab("side");
    setRightPanelOpen(true);
    void chrome.storage.local.set({ rightPanelOpen: true, rightPanelTab: "agents" });
    const requestId = sideChat.open(summary.id);
    try {
      const page = await request<MessagesPage>("messages", {
        thread: summary.id,
        cursor: 0,
      });
      if (!sideChat.isCurrent(requestId)) return;
      setSideMessages(page.messages);
      sideChat.loaded(requestId);
    } catch (caught) {
      if (!sideChat.isCurrent(requestId)) return;
      sideChat.failed(requestId, errorText(caught));
    }
  }

  function closeSideThread() {
    sideChat.close();
    setSideThread(null);
    setSideMessages([]);
    openRightPanel("agents");
  }

  async function openImportedThread(threadId: string) {
    const requestId = transcriptLoad.resolve(threadId);
    const result = await fetchThreadList();
    if (!transcriptLoad.isCurrent(requestId)) return;
    if (!result.ok) {
      transcriptLoad.resolveFailed(requestId);
      setError(result.error);
      return;
    }
    const summary = result.threads.find((entry) => entry.id === threadId);
    if (!summary) {
      const message = "The imported thread is no longer available";
      transcriptLoad.resolveFailed(requestId);
      setError(message);
      return;
    }
    openThread(summary);
  }

  async function loadHarness(
    harness: Harness,
    preferred: { model?: string | null; effort?: string | null } = {},
    profileOverride?: string,
  ) {
    setError(null);
    setModelsLoading(true);
    const token = ++harnessLoad.current;
    try {
      let catalog: ComposerCatalog;
      let nextModelEfforts: Record<string, string[]> = {};
      if (harness.kind === "configured") {
        catalog = {
          models: harness.model ? [harness.model] : [],
          current: harness.model ?? "",
          efforts: harness.effort.values,
        };
      } else {
        const requestedProfile =
          profileOverride ??
          profileCatalog?.providers.find((entry) => entry.id === harness.id)?.active ??
          harness.profile;
        const [modelCatalog, effortCatalog] = await Promise.all([
          request<ModelCatalog>("models", {
            provider: harness.id,
            cwd: cwd || undefined,
            profile: requestedProfile || undefined,
          }),
          request<EffortCatalog>("efforts", { provider: harness.id }),
        ]);
        nextModelEfforts = modelCatalog.model_efforts ?? {};
        catalog = {
          models: modelCatalog.models,
          current: modelCatalog.current,
          efforts: effortCatalog.effort.values,
          modelEfforts: nextModelEfforts,
        };
      }
      if (token !== harnessLoad.current) return null;
      const selection = resolveComposerSelection(catalog, preferred);
      setModels(selection.models);
      setModel(selection.model);
      setProviderEfforts(catalog.efforts);
      setModelEfforts(nextModelEfforts);
      setEffort(selection.effort);
      setModelsLoading(false);
      return selection;
    } catch (caught) {
      if (token === harnessLoad.current) {
        setError(String(caught));
        setModelsLoading(false);
      }
      return null;
    }
  }

  function rememberHarnessSelection(
    harnessId: string,
    nextModel: string,
    nextEffort: string,
  ) {
    if (!harnessId) return;
    const next = {
      ...harnessSelections.current,
      [harnessId]: { model: nextModel, effort: nextEffort },
    };
    harnessSelections.current = next;
    void chrome.storage.local.set({ harnessSelections: next });
  }

  async function persistThreadConfig(patch: {
    provider?: string;
    model?: string;
    effort?: string;
  }) {
    if (!thread) return;
    try {
      const result = await request<{ thread: Thread }>("thread-config", {
        thread: thread.id,
        ...patch,
      });
      setThread((current) => {
        if (!current || current.id !== result.thread.id) return current;
        const next = mergeThreadConfigResponse(current, result.thread);
        void chrome.storage.local.set({ thread: next });
        return next;
      });
      void refreshThreads();
    } catch (caught) {
      setError(String(caught));
    }
  }

  async function stageAttachments(files: FileList | File[] | null) {
    const list = files ? Array.from(files) : [];
    if (list.length === 0) return;
    const scope = attachmentStageScope(thread?.id ?? null, thread?.cwd ?? cwd);
    const requestId = attachmentStage.begin(scope);
    if (requestId === null) return;
    attachStageFiles.current = { scope, files: list };
    setError(null);
    try {
      for (const file of list) {
        if (!attachmentStage.isCurrent(requestId)) return;
        const kind = attachmentKindForName(file.name);
        if (!attachmentSupport(selectedHarness, kind)) {
          setError(attachmentSupportMessage(kind));
          continue;
        }
        const data = await readFileBase64(file);
        if (!attachmentStage.isCurrent(requestId)) return;
        const staged = await request<PendingAttachment>("attach-stage", {
          name: file.name,
          data,
        });
        if (!attachmentStage.isCurrent(requestId)) return;
        setAttachments((current) =>
          current.length >= 4 || current.some((entry) => entry.path === staged.path)
            ? current
            : [...current, { ...staged, kind }],
        );
      }
      attachmentStage.done(requestId);
      attachStageFiles.current = null;
    } catch (caught) {
      attachmentStage.fail(requestId, errorText(caught));
    } finally {
      if (attachInputRef.current) attachInputRef.current.value = "";
    }
  }

  /// Replays the files of the failed batch. The scope change effect clears
  /// both the failure and this ref, so a stale failure can never replay into
  /// another thread.
  function retryStageAttachments() {
    const pending = attachStageFiles.current;
    if (!pending) return;
    void stageAttachments(pending.files);
  }

  function removeAttachment(path: string) {
    setAttachments((current) => current.filter((entry) => entry.path !== path));
  }

  async function runPermission(payload: PermissionPayload, requestId: number) {
    const current = () =>
      turnControl.isCurrent(payload.threadId, "permission", requestId);
    try {
      const result = await request<{
        thread: { id: string; permission_mode: string };
        changed: boolean;
      }>("thread-permission", { thread: payload.threadId, mode: payload.mode });
      if (!current()) return;
      turnControl.done(payload.threadId, "permission", requestId);
      setThread((currentThread) => {
        if (!currentThread || currentThread.id !== result.thread.id) {
          return currentThread;
        }
        const next = {
          ...currentThread,
          permission_mode: result.thread.permission_mode,
        };
        void chrome.storage.local.set({ thread: next });
        return next;
      });
      void refreshThreads();
    } catch (caught) {
      if (!current()) return;
      turnControl.fail(payload.threadId, "permission", requestId, errorText(caught));
    }
  }

  function changePermission(mode: PermissionMode) {
    if (!thread) {
      setDraftPermission(mode);
      return;
    }
    const payload: PermissionPayload = {
      kind: "permission",
      threadId: thread.id,
      mode,
    };
    const requestId = startTurnControl(payload);
    if (requestId === null) return;
    void runPermission(payload, requestId);
  }

  /// Changes one thread's goal through the per-thread goal action machine:
  /// a repeat click on a thread that is working is dropped, another thread can
  /// change its goal at the same time, a failure shows a plain error with Try
  /// again on its own thread, and the goal menu closes only when the reply
  /// belongs to the thread still on screen.
  async function changeGoal(action: GoalAction, objective?: string) {
    if (!thread) {
      setError("Choose or start a thread before changing a goal");
      return false;
    }
    const threadId = thread.id;
    const requestId = goalAction.begin(threadId, action);
    if (requestId === null) return false;
    try {
      const result = await request<{
        thread: {
          id: string;
          goal: string | null;
          goal_paused: boolean;
          goal_status: string;
          goal_started_at: string | null;
          goal_paused_at: string | null;
          goal_checks: number;
          goal_last_check: string | null;
        };
        changed: boolean;
      }>("thread-goal", {
        thread: threadId,
        action,
        ...(objective === undefined ? {} : { goal: objective }),
        expected_goal: thread.goal ?? null,
        expected_goal_paused: Boolean(thread.goal_paused),
        expected_goal_status: goalStatusFromThread(thread),
        expected_goal_started_at: thread.goal_started_at ?? null,
        expected_goal_paused_at: thread.goal_paused_at ?? null,
      });
      const current = goalAction.isCurrent(threadId, requestId);
      if (current) {
        goalAction.done(threadId, requestId);
        setThread((activeThread) => {
          if (!activeThread || activeThread.id !== result.thread.id) return activeThread;
          const next = {
            ...activeThread,
            goal: result.thread.goal,
            goal_paused: result.thread.goal_paused,
            goal_status: result.thread.goal_status,
            goal_started_at: result.thread.goal_started_at,
            goal_paused_at: result.thread.goal_paused_at,
            goal_checks: result.thread.goal_checks,
            goal_last_check: result.thread.goal_last_check,
          };
          void chrome.storage.local.set({ thread: next });
          return next;
        });
        setGoalClock(Date.now());
      }
      void refreshThreads();
      return current && activeThreadIdRef.current === threadId;
    } catch (caught) {
      goalAction.fail(threadId, requestId, action, objective ?? null, String(caught));
      // A stale-write conflict means another writer moved the goal; pull the
      // host state so the banner and chip show the current objective.
      void refreshThreads();
      return false;
    }
  }

  function runGoalAction(action: GoalAction, closeMenu = true) {
    void changeGoal(action).then((ok) => {
      if (ok && closeMenu) setGoalMenuOpen(false);
    });
  }

  function setGoal(objective: string) {
    void changeGoal("set", objective).then((ok) => {
      if (ok) setGoalMenuOpen(false);
    });
  }

  /// Replays the action that failed on the thread on screen.
  function retryGoalAction() {
    if (!thread) return;
    const row = goalActionRow(goalAction.state, thread.id);
    if (!row.retryAction) return;
    void changeGoal(row.retryAction, row.retryObjective ?? undefined).then((ok) => {
      if (ok) setGoalMenuOpen(false);
    });
  }

  async function switchHarness(harness: Harness) {
    setSelected(harness.id);
    const harnessProfile =
      profileCatalog?.providers.find((entry) => entry.id === harness.id)?.active ??
      harness.profile ??
      "default";
    const selectionKey = composerSelectionKey(harness.id, harnessProfile);
    const remembered = harnessSelections.current[selectionKey];
    const previewModel = harnessPreviewModel(harness, remembered);
    setModel(previewModel);
    if (remembered?.effort) setEffort(remembered.effort);
    const selection = await loadHarness(harness, remembered, harnessProfile);
    if (!selection) return;
    rememberHarnessSelection(selectionKey, selection.model, selection.effort);
    if (thread) {
      await persistThreadConfig({
        provider: harness.id,
        model: selection.model,
        effort: selection.effort,
      });
    }
  }

  function changeModel(nextModel: string) {
    const nextEfforts = effortsForModel(nextModel, providerEfforts, modelEfforts);
    const nextEffort = pickComposerValue(nextEfforts, effort);
    const selectionKey = composerSelectionKey(selected, activeProfile);
    setModel(nextModel);
    if (nextEffort !== effort) setEffort(nextEffort);
    rememberHarnessSelection(selectionKey, nextModel, nextEffort);
    if (thread) {
      void persistThreadConfig(
        nextEffort !== effort
          ? { model: nextModel, effort: nextEffort }
          : { model: nextModel },
      );
    }
  }

  function changeEffort(nextEffort: string) {
    const selectionKey = composerSelectionKey(selected, activeProfile);
    setEffort(nextEffort);
    rememberHarnessSelection(selectionKey, model, nextEffort);
    if (thread) void persistThreadConfig({ effort: nextEffort });
  }

  async function refreshGrants() {
    try {
      setGrants(await listGrants());
    } catch (caught) {
      setBrowserError(String(caught));
    }
  }

  function persistTabActivity(entries: TabActivityEntry[]) {
    try {
      void chrome.storage.session
        .set({ [TAB_ACTIVITY_STORAGE_KEY]: entries })
        .catch(() => undefined);
    } catch {
      // Session storage is unavailable outside the extension runtime.
    }
  }

  function updateTabActivity(updater: (entries: TabActivityEntry[]) => TabActivityEntry[]) {
    setTabActivity((current) => {
      const next = updater(current);
      if (next !== current) persistTabActivity(next);
      return next;
    });
  }

  function rememberOpenedTab(
    actionId: string,
    kind: TabActivityKind,
    tabId: number,
    knownUrl: string,
  ) {
    void (async () => {
      let info: chrome.tabs.Tab | null = null;
      try {
        info = await chrome.tabs.get(tabId);
      } catch {
        info = null;
      }
      const entry = createTabActivity({
        actionId,
        kind,
        tabId,
        windowId: info?.windowId,
        url: info?.pendingUrl || info?.url || knownUrl,
        title: info?.title ?? "",
        loading: info === null ? false : info.status === "loading",
      });
      updateTabActivity((entries) => {
        const remembered = rememberTabActivity(entries, entry);
        return info === null ? markTabClosed(remembered, tabId) : remembered;
      });
    })();
  }

  function clearTabActivity() {
    updateTabActivity(() => []);
  }

  function usePromptFromMessage(text: string) {
    const next = text.trim();
    if (!next) return;
    setPrompt(next);
    composerSend.promptEdited();
    setPromptCursor(next.length);
    placePromptCaret(next, next.length);
    saveDraft(composerDraftKey(), next);
    setComposerExpanded(true);
    setTurnNotice(null);
  }

  function agentLabelFor(providerId?: string | null) {
    const id = providerId || selected;
    const name = harnesses.find((entry) => entry.id === id)?.name;
    return name || id || "Agent";
  }

  function announceReply(text: string) {
    setReplyAnnouncement("");
    if (replyAnnounceTimer.current !== null) window.clearTimeout(replyAnnounceTimer.current);
    replyAnnounceTimer.current = window.setTimeout(() => {
      setReplyAnnouncement(text);
      replyAnnounceTimer.current = null;
    }, 100);
  }

  function startReply(message: Message) {
    replySeq.current += 1;
    replyClaims.current = forgetReplyClaim(replyClaims.current, replyScope);
    const target: ReplyTarget = {
      id: `${Date.now().toString(36)}-${replySeq.current}`,
      messageId: String(message.id),
      author: message.role === "assistant" ? "agent" : "user",
      label: message.role === "assistant" ? agentLabelFor(message.provider) : null,
      excerpt: replyExcerpt(message.text),
    };
    setReplyTargets((current) => ({ ...current, [replyScope]: target }));
    announceReply(replyStripLabel(target));
    placePromptCaret(prompt, prompt.length);
  }

  function cancelReply() {
    if (!replyTarget) return;
    replyClaims.current = forgetReplyClaim(replyClaims.current, replyScope);
    setReplyTargets((current) => {
      if (!current[replyScope]) return current;
      const next = { ...current };
      delete next[replyScope];
      return next;
    });
    announceReply("Reply cancelled");
  }

  /// Clears the reply strip a successful delivery quoted, only while that
  /// delivery still owns the strip: a newer send that quoted the same target
  /// has claimed it again, so an older send's late success clears nothing.
  function clearReplyTarget(scope: string, id: string, claim: number) {
    const released = releaseReplyClaim(replyClaims.current, { scope, id, claim });
    replyClaims.current = released.state;
    if (!released.owned) return;
    setReplyTargets((current) => {
      if (current[scope]?.id !== id) return current;
      const next = { ...current };
      delete next[scope];
      return next;
    });
    setReplyAnnouncement("");
  }

  function revealReplyTarget(fromKeyboard: boolean) {
    if (!replyTarget?.messageId) return;
    const messageId =
      typeof CSS !== "undefined" && typeof CSS.escape === "function"
        ? CSS.escape(replyTarget.messageId)
        : replyTarget.messageId;
    const row = document.querySelector<HTMLElement>(
      `[data-anchor-key="message:${messageId}"]`,
    );
    if (!row) return;
    const reducedMotion =
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    row.scrollIntoView({ block: "center", behavior: followScrollBehavior(reducedMotion) });
    row.setAttribute("data-reply-landed", "");
    if (fromKeyboard) {
      if (!row.hasAttribute("tabindex")) row.tabIndex = -1;
      row.focus({ preventScroll: true });
    }
    if (replyLandingTimer.current !== null) window.clearTimeout(replyLandingTimer.current);
    replyLandingTimer.current = window.setTimeout(() => {
      row.removeAttribute("data-reply-landed");
      replyLandingTimer.current = null;
    }, 1500);
  }

  /// Starts one Browser tabs action from a control. Returns the request id or
  /// null when the key already has a request in flight (a repeat click).
  function startTabAction(payload: TabActionPayload): number | null {
    const requestId = tabActions.begin(payload);
    if (requestId === null) return null;
    setTabNotice(null);
    void runTabActionPayload(payload, requestId);
    return requestId;
  }

  /// Replays the exact payload that failed on a control key.
  function retryTabActionKey(key: string) {
    const next = tabActions.retry(key);
    if (next === null) return;
    void runTabActionPayload(next.payload, next.requestId);
  }

  /// Runs one Browser tabs action. Only the newest request for its key paints
  /// state, settles its spinner, or records a failure that keeps the exact
  /// payload Try again replays.
  async function runTabActionPayload(
    payload: TabActionPayload,
    requestId: number,
  ): Promise<boolean> {
    const key = tabActionKey(payload);
    setBrowserError(null);
    try {
      switch (payload.kind) {
        case "new-tab": {
          const opened = await newTabAction("New tab");
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: opened.actionId,
            kind: "new_tab",
            label: "Opened a new tab",
          });
          rememberOpenedTab(opened.actionId, "new_tab", opened.tabId, "");
          await refreshTabList();
          break;
        }
        case "read-active": {
          const active = await readActiveTab();
          if (!tabActions.isCurrent(key, requestId)) return true;
          setSnapshot(active);
          break;
        }
        case "read-tabs": {
          await loadTabList();
          break;
        }
        case "open-url": {
          const opened = await openUrlAction(payload.url, "Open URL");
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: opened.actionId,
            kind: "open_url",
            label: `Opened ${payload.url}`,
          });
          rememberOpenedTab(opened.actionId, "open_url", opened.tabId, payload.url);
          setOpenUrlValue("");
          await refreshTabList();
          break;
        }
        case "search-web": {
          const opened = await openSearchAction(payload.query, "Search the web");
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: opened.actionId,
            kind: "open_search",
            label: `Searched ${payload.query}`,
          });
          rememberOpenedTab(opened.actionId, "open_search", opened.tabId, "");
          setOpenUrlValue("");
          await refreshTabList();
          break;
        }
        case "undo": {
          await undoTabAction(payload.actionId);
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction((current) =>
            current?.id === payload.actionId ? null : current,
          );
          await refreshTabList();
          break;
        }
        case "enable-sessions": {
          const granted = await requestSessionsPermission();
          if (!tabActions.isCurrent(key, requestId)) return true;
          setSessionsGranted(granted);
          break;
        }
        case "close-origin": {
          const result = await closeTabsMatching(payload.origin, "Close matching tabs");
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: result.actionId,
            kind: "close_tabs_matching",
            label: `Closed ${result.count} tabs from ${payload.origin}`,
          });
          setPendingCloseOrigin(null);
          await refreshTabList();
          break;
        }
        case "close-selected": {
          const result = await closeTabsAction(payload.tabs, "Close selected tabs");
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: result.actionId,
            kind: "close_tabs",
            label: `Closed ${countLabel(result.count, "tab")}`,
          });
          setPendingCloseSelected(false);
          setSelectedTabs([]);
          await refreshTabList();
          break;
        }
        case "revoke": {
          try {
            await revokeOrigin(payload.origin);
          } finally {
            await refreshGrants();
          }
          break;
        }
        case "message-open-url": {
          const opened = await openUrlAction(payload.url, "Open from message");
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: opened.actionId,
            kind: "open_url",
            label: `Opened ${payload.url}`,
          });
          rememberOpenedTab(opened.actionId, "open_url", opened.tabId, payload.url);
          await refreshTabList();
          break;
        }
        case "switch-activity": {
          let info: chrome.tabs.Tab;
          try {
            info = await chrome.tabs.get(payload.tabId);
          } catch {
            if (tabActions.isCurrent(key, requestId)) {
              updateTabActivity((entries) => markTabClosed(entries, payload.tabId));
              tabActions.fail(key, requestId, "Tab is no longer open");
            }
            return false;
          }
          const tab: TabInfo = {
            id: payload.tabId,
            windowId: info.windowId ?? payload.windowId,
            title: info.title ?? payload.title,
            url: info.url ?? payload.url,
            active: info.active,
            pinned: info.pinned,
            muted: info.mutedInfo?.muted ?? false,
            discarded: info.discarded,
            incognito: info.incognito,
            groupId: info.groupId ?? -1,
            index: info.index ?? 0,
          };
          const result = await focusTabAction(tab, "Switch to tab");
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: result.actionId,
            kind: "focus_tab",
            label: `Focused ${tab.title || tab.url}`,
          });
          await refreshTabList();
          break;
        }
        case "focus": {
          const result = await focusTabAction(payload.tab, "Focus tab");
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: result.actionId,
            kind: "focus_tab",
            label: `Focused ${payload.tab.title || payload.tab.url}`,
          });
          await refreshTabList();
          break;
        }
        case "read": {
          const read = await readTab(payload.tab);
          if (!tabActions.isCurrent(key, requestId)) return true;
          setSnapshot(read);
          break;
        }
        case "allow-read": {
          const origin = originOf(payload.tab.url);
          if (!origin) return false;
          await grantOrigin(origin);
          await refreshGrants();
          const read = await readTab(payload.tab);
          if (!tabActions.isCurrent(key, requestId)) return true;
          setSnapshot(read);
          break;
        }
        case "pin": {
          const result = await setPinnedAction(
            payload.tab,
            payload.pinned,
            payload.pinned ? "Pin tab" : "Unpin tab",
          );
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: result.actionId,
            kind: "pin_tab",
            label: `${payload.pinned ? "Pinned" : "Unpinned"} ${
              payload.tab.title || payload.tab.url
            }`,
          });
          await refreshTabList();
          break;
        }
        case "mute": {
          const result = await setMutedAction(
            payload.tab,
            payload.muted,
            payload.muted ? "Mute tab" : "Unmute tab",
          );
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: result.actionId,
            kind: "mute_tab",
            label: `${payload.muted ? "Muted" : "Unmuted"} ${
              payload.tab.title || payload.tab.url
            }`,
          });
          await refreshTabList();
          break;
        }
        case "reload": {
          const result = await reloadTabAction(payload.tab, "Reload tab");
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: result.actionId,
            kind: "reload_tab",
            label: `Reloaded ${payload.tab.title || payload.tab.url}`,
          });
          await refreshTabList();
          break;
        }
        case "duplicate": {
          const result = await duplicateTabAction(payload.tab, "Duplicate tab");
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: result.actionId,
            kind: "duplicate_tab",
            label: `Duplicated ${payload.tab.title || payload.tab.url}`,
          });
          rememberOpenedTab(result.actionId, "duplicate_tab", result.tabId, payload.tab.url);
          await refreshTabList();
          break;
        }
        case "move": {
          const result = await moveTabAction(payload.tab, "Move tab to a new window");
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: result.actionId,
            kind: "move_tab",
            label: `Moved ${payload.tab.title || payload.tab.url} to a new window`,
          });
          await refreshTabList();
          break;
        }
        case "discard": {
          const result = await discardTabAction(payload.tab, "Discard tab");
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: result.actionId,
            kind: "discard_tab",
            label: `Discarded ${payload.tab.title || payload.tab.url}`,
          });
          await refreshTabList();
          break;
        }
        case "group": {
          const result = await groupTabsAction(payload.tab, "Group tabs");
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: result.actionId,
            kind: "group_tabs",
            label: `Grouped ${result.count} tabs from ${
              originOf(payload.tab.url) ?? "this site"
            }`,
          });
          await refreshTabList();
          break;
        }
        case "rename": {
          const result = await renameTabAction(payload.tab, payload.name, "Rename tab");
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: result.actionId,
            kind: "rename_tab",
            label: `Renamed ${payload.tab.title || payload.tab.url} to ${payload.name}`,
          });
          setPendingRename(null);
          await refreshTabList();
          break;
        }
        case "grant-rename": {
          const origin = originOf(payload.tab.url);
          if (!origin) return false;
          await grantOrigin(origin);
          await refreshGrants();
          const result = await renameTabAction(payload.tab, payload.name, "Rename tab");
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: result.actionId,
            kind: "rename_tab",
            label: `Renamed ${payload.tab.title || payload.tab.url} to ${payload.name}`,
          });
          setPendingRename(null);
          await refreshTabList();
          break;
        }
        case "navigate": {
          const result = await updateTabUrlAction(payload.tab, payload.url, "Update tab URL");
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: result.actionId,
            kind: "update_tab",
            label: `Updated ${payload.tab.title || payload.tab.url} to ${payload.url}`,
          });
          setPendingNavigate(null);
          await refreshTabList();
          break;
        }
        case "close": {
          const closed = await closeTabAction(payload.tab, "Close tab");
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: closed.actionId,
            kind: "close_tab",
            label: `Closed ${payload.tab.title || payload.tab.url}`,
          });
          setPendingClose(null);
          await refreshTabList();
          break;
        }
        case "move-to-window": {
          const result = await moveTabToWindowAction(
            payload.tab,
            payload.windowId,
            "Move tab to window",
          );
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: result.actionId,
            kind: "move_tab",
            label: `Moved ${payload.tab.title || payload.tab.url} to window ${windowNumber(
              tabWindows,
              payload.windowId,
            )}`,
          });
          await refreshTabList();
          break;
        }
        case "move-to-group": {
          const result = await moveTabsToGroupAction(
            [payload.tab],
            payload.group,
            "Move tab to group",
          );
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: result.actionId,
            kind: "move_to_group",
            label: `Moved ${payload.tab.title || payload.tab.url} to ${tabGroupTitle(
              payload.group,
            )}`,
          });
          await refreshTabList();
          break;
        }
        case "ungroup-tab": {
          const result = await ungroupTabsAction(
            [payload.tab],
            payload.group,
            "Ungroup tab",
          );
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: result.actionId,
            kind: "ungroup_tabs",
            label: `Ungrouped ${payload.tab.title || payload.tab.url}`,
          });
          await refreshTabList();
          break;
        }
        case "enable-groups": {
          const granted = await requestTabGroupsPermission();
          if (!tabActions.isCurrent(key, requestId)) return true;
          if (!granted) throw new Error("Tab grouping permission was not granted");
          await refreshTabList();
          break;
        }
        case "group-selected": {
          const result = await groupSelectedTabsAction(
            payload.tabs,
            payload.name,
            payload.color,
            "Group tabs",
          );
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: result.actionId,
            kind: "group_selected",
            label: `Grouped ${countLabel(result.count, "tab")}`,
          });
          setPendingGroupCreate(null);
          setSelectedTabs([]);
          await refreshTabList();
          break;
        }
        case "update-group": {
          const result = await updateTabGroupAction(
            payload.group,
            payload.changes,
            "Update group",
          );
          if (!tabActions.isCurrent(key, requestId)) return true;
          const label =
            payload.changes.title !== undefined
              ? `Renamed group to ${payload.changes.title}`
              : payload.changes.color !== undefined
                ? "Changed group color"
                : payload.changes.collapsed
                  ? "Collapsed group"
                  : "Expanded group";
          setLastAction({ id: result.actionId, kind: "update_group", label });
          if (payload.changes.title !== undefined) setPendingGroupRename(null);
          await refreshTabList();
          break;
        }
        case "ungroup-group": {
          const result = await ungroupTabsAction(
            payload.tabs,
            payload.group,
            "Ungroup tabs",
          );
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: result.actionId,
            kind: "ungroup_tabs",
            label: `Ungrouped ${countLabel(result.count, "tab")}`,
          });
          await refreshTabList();
          break;
        }
        case "close-group": {
          const result = await closeTabGroupAction(
            payload.group,
            payload.tabs,
            "Close group",
          );
          if (!tabActions.isCurrent(key, requestId)) return true;
          setLastAction({
            id: result.actionId,
            kind: "close_tabs",
            label: `Closed ${countLabel(result.count, "tab")} in ${tabGroupTitle(
              payload.group,
            )}`,
          });
          setPendingCloseGroup(null);
          await refreshTabList();
          break;
        }
      }
      if (tabActions.isCurrent(key, requestId)) tabActions.done(key, requestId);
      return true;
    } catch (caught) {
      if (tabActions.isCurrent(key, requestId)) {
        tabActions.fail(key, requestId, String(caught));
      }
      return false;
    }
  }

  /// Reads the tab list, groups, windows, and grants. The newest read wins:
  /// an older reply never paints rows, groups, or the inline failure.
  async function loadTabList(): Promise<boolean> {
    const requestId = tabList.begin();
    try {
      const [found, groupsAvailable, granted] = await Promise.all([
        readTabs(),
        hasTabGroupsPermission(),
        hasSessionsPermission(),
      ]);
      if (!tabList.isCurrent(requestId)) return false;
      const [groups, windows] = await Promise.all([
        groupsAvailable ? readTabGroups().catch(() => []) : Promise.resolve([]),
        readWindows().catch(() => []),
      ]);
      if (!tabList.isCurrent(requestId)) return false;
      setTabs(found);
      setTabGroups(groups);
      setTabGroupsAvailable(groupsAvailable);
      setTabWindows(windows);
      setSessionsGranted(granted);
      setSelectedTabs((current) =>
        current.filter((id) => found.some((tab) => tab.id === id)),
      );
      setPendingRename((current) =>
        current && found.some((tab) => tab.id === current.id) ? current : null,
      );
      setPendingNavigate((current) =>
        current && found.some((tab) => tab.id === current.id) ? current : null,
      );
      setPendingClose((current) =>
        current !== null && found.some((tab) => tab.id === current) ? current : null,
      );
      setPendingGroupCreate((current) => {
        if (!current) return null;
        const tabIds = current.tabIds.filter((id) =>
          found.some((tab) => tab.id === id),
        );
        return tabIds.length > 0 ? { ...current, tabIds } : null;
      });
      setPendingGroupRename((current) =>
        current && groups.some((group) => group.id === current.groupId)
          ? current
          : null,
      );
      setPendingCloseGroup((current) =>
        current && groups.some((group) => group.id === current.groupId)
          ? current
          : null,
      );
      tabList.ok(requestId);
      void auditTabs(found).catch(() => undefined);
      void refreshGrants();
      return true;
    } catch (caught) {
      if (!tabList.isCurrent(requestId)) return false;
      tabList.fail(requestId, String(caught));
      return false;
    }
  }

  /// Reloads the tab list after a settled action. A list failure shows the
  /// list's own inline error with Try again, not the workspace banner.
  async function refreshTabList(): Promise<void> {
    await loadTabList();
  }

  function newTabNow() {
    startTabAction({ kind: "new-tab" });
  }

  function readActivePage() {
    startTabAction({ kind: "read-active" });
  }

  function readTabsNow() {
    startTabAction({ kind: "read-tabs" });
  }

  function switchToActivityTab(entry: TabActivityEntry) {
    startTabAction({
      kind: "switch-activity",
      tabId: entry.tabId,
      windowId: entry.windowId,
      title: entry.title,
      url: entry.url,
    });
  }

  function searchNow() {
    const query = openUrlValue.trim();
    if (!query) return;
    startTabAction({ kind: "search-web", query });
  }

  function openUrlNow() {
    const url = openUrlValue.trim();
    if (!url) return;
    startTabAction({ kind: "open-url", url });
  }

  /// Starts a message URL button through the same broker and lifecycle and
  /// returns the outcome the Rich UI block shows inline: success, or the plain
  /// failure with Try again that replays the stored payload.
  async function openUrlFromMessage(
    messageId: number,
    url: string,
  ): Promise<RichOpenUrlResult> {
    const payload: TabActionPayload = { kind: "message-open-url", messageId, url };
    const key = tabActionKey(payload);
    const requestId = tabActions.begin(payload);
    if (requestId === null) return false;
    setTurnNotice(null);
    return runMessageUrlAction(key, payload, requestId);
  }

  async function retryMessageUrl(key: string): Promise<RichOpenUrlResult> {
    const next = tabActions.retry(key);
    if (next === null) return false;
    return runMessageUrlAction(key, next.payload, next.requestId);
  }

  async function runMessageUrlAction(
    key: string,
    payload: TabActionPayload,
    requestId: number,
  ): Promise<RichOpenUrlResult> {
    const ok = await runTabActionPayload(payload, requestId);
    if (ok) return true;
    const failure = tabActions.view(key);
    return {
      ok: false,
      message: failure.error
        ? transportDetailMessage(failure.error)
        : "Could not open the tab",
      retry: () => retryMessageUrl(key),
    };
  }

  /// Opens the rename, change URL, or close-origin form for a row, or starts
  /// the broker action for the menu choices that run immediately.
  function runRowAction(tab: TabInfo, action: string) {
    if (action === "rename") {
      setPendingNavigate(null);
      setPendingRename({ id: tab.id, value: tab.title });
      return;
    }
    if (action === "navigate") {
      setPendingRename(null);
      setPendingNavigate({ id: tab.id, value: tab.url });
      return;
    }
    if (action === "close-origin") {
      const origin = originOf(tab.url);
      if (origin) setPendingCloseOrigin(origin);
      return;
    }
    if (action === "copy-url") {
      copyTabUrl(tab);
      return;
    }
    if (action === "new-group") {
      setPendingGroupRename(null);
      setPendingGroupCreate({
        tabIds: [tab.id],
        name: defaultGroupName(1),
        color: "blue",
      });
      return;
    }
    if (action.startsWith("window:")) {
      const windowId = Number(action.slice("window:".length));
      if (Number.isInteger(windowId)) {
        startTabAction({ kind: "move-to-window", tab, windowId });
      }
      return;
    }
    if (action.startsWith("group:")) {
      const groupId = Number(action.slice("group:".length));
      const group = tabGroups.find((entry) => entry.id === groupId);
      if (group) startTabAction({ kind: "move-to-group", tab, group });
      return;
    }
    if (action === "ungroup-tab") {
      const group =
        tab.groupId >= 0 ? (tabGroups.find((entry) => entry.id === tab.groupId) ?? null) : null;
      startTabAction({ kind: "ungroup-tab", tab, group });
      return;
    }
    if (action === "focus") {
      startTabAction({ kind: "focus", tab });
    } else if (action === "pin") {
      startTabAction({ kind: "pin", tab, pinned: !tab.pinned });
    } else if (action === "mute") {
      startTabAction({ kind: "mute", tab, muted: !tab.muted });
    } else if (action === "reload") {
      startTabAction({ kind: "reload", tab });
    } else if (action === "duplicate") {
      startTabAction({ kind: "duplicate", tab });
    } else if (action === "move") {
      startTabAction({ kind: "move", tab });
    } else if (action === "discard") {
      startTabAction({ kind: "discard", tab });
    } else if (action === "group") {
      startTabAction({ kind: "group", tab });
    }
  }

  function closeOriginNow() {
    const origin = pendingCloseOrigin;
    if (!origin) return;
    startTabAction({ kind: "close-origin", origin });
  }

  function confirmClose(tab: TabInfo) {
    startTabAction({ kind: "close", tab });
  }

  function confirmRename(tab: TabInfo) {
    const draft = pendingRename;
    if (!draft || draft.id !== tab.id) return;
    const name = draft.value.trim();
    if (!name) {
      setBrowserError("Enter a tab name");
      return;
    }
    startTabAction({ kind: "rename", tab, name });
  }

  function grantAndRename(tab: TabInfo) {
    const draft = pendingRename;
    if (!draft || draft.id !== tab.id) return;
    const name = draft.value.trim();
    if (!name) {
      setBrowserError("Enter a tab name");
      return;
    }
    startTabAction({ kind: "grant-rename", tab, name });
  }

  function confirmNavigate(tab: TabInfo) {
    const draft = pendingNavigate;
    if (!draft || draft.id !== tab.id) return;
    const normalized = normalizeTabUrl(draft.value.trim());
    if (!normalized) {
      setBrowserError("Enter an http or https URL");
      return;
    }
    startTabAction({ kind: "navigate", tab, url: normalized });
  }

  function toggleTabSelected(tabId: number) {
    setPendingCloseSelected(false);
    setSelectedTabs((current) =>
      current.includes(tabId)
        ? current.filter((entry) => entry !== tabId)
        : [...current, tabId],
    );
  }

  function confirmCloseSelected() {
    const targets = tabs.filter((tab) => selectedTabs.includes(tab.id));
    if (targets.length === 0) {
      setPendingCloseSelected(false);
      return;
    }
    startTabAction({ kind: "close-selected", tabs: targets });
  }

  function undoLast() {
    if (!lastAction) return;
    startTabAction({ kind: "undo", actionId: lastAction.id });
  }

  function enableSessions() {
    startTabAction({ kind: "enable-sessions" });
  }

  function copyTabUrl(tab: TabInfo) {
    if (!tab.url) return;
    setTabNotice(null);
    void navigator.clipboard
      .writeText(tab.url)
      .then(() => setTabNotice("Copied URL"))
      .catch(() => setBrowserError("Could not copy the URL"));
  }

  function openGroupCreate(tabIds: number[]) {
    if (tabIds.length === 0) return;
    setPendingCloseSelected(false);
    setPendingGroupRename(null);
    setPendingGroupCreate({
      tabIds,
      name: defaultGroupName(tabIds.length),
      color: "blue",
    });
  }

  function confirmGroupCreate() {
    const draft = pendingGroupCreate;
    if (!draft) return;
    if (groupNameError(draft.name) !== null) return;
    const targets = tabs.filter((tab) => draft.tabIds.includes(tab.id));
    if (targets.length === 0) {
      setPendingGroupCreate(null);
      return;
    }
    startTabAction({
      kind: "group-selected",
      tabs: targets,
      name: draft.name.trim(),
      color: draft.color,
    });
  }

  function confirmGroupRename(group: TabGroupInfo) {
    const draft = pendingGroupRename;
    if (!draft || draft.groupId !== group.id) return;
    if (groupNameError(draft.value) !== null) return;
    startTabAction({
      kind: "update-group",
      group,
      changes: { title: draft.value.trim() },
    });
  }

  function setGroupColor(group: TabGroupInfo, color: TabGroupColor) {
    if (color === group.color) return;
    startTabAction({ kind: "update-group", group, changes: { color } });
  }

  function runGroupAction(group: TabGroupInfo, action: string) {
    if (action === "rename") {
      setPendingCloseGroup(null);
      setPendingGroupRename({ groupId: group.id, value: group.title });
      return;
    }
    if (action === "ungroup") {
      ungroupGroup(group);
      return;
    }
    if (action === "close") {
      setPendingGroupRename(null);
      setPendingCloseGroup({ groupId: group.id });
    }
  }

  function toggleGroupCollapsed(group: TabGroupInfo) {
    startTabAction({
      kind: "update-group",
      group,
      changes: { collapsed: !group.collapsed },
    });
  }

  function ungroupGroup(group: TabGroupInfo) {
    const members = tabs.filter((tab) => tab.groupId === group.id);
    if (members.length === 0) return;
    startTabAction({ kind: "ungroup-group", group, tabs: members });
  }

  function confirmCloseGroup() {
    const pending = pendingCloseGroup;
    if (!pending) return;
    const group = tabGroups.find((entry) => entry.id === pending.groupId);
    if (!group) {
      setPendingCloseGroup(null);
      return;
    }
    const members = tabs.filter((tab) => tab.groupId === group.id);
    if (members.length === 0) {
      setPendingCloseGroup(null);
      return;
    }
    startTabAction({ kind: "close-group", group, tabs: members });
  }

  function allowAndRead(tab: TabInfo) {
    if (!originOf(tab.url)) return;
    startTabAction({ kind: "allow-read", tab });
  }

  function readGranted(tab: TabInfo) {
    startTabAction({ kind: "read", tab });
  }

  function revoke(origin: string) {
    startTabAction({ kind: "revoke", origin });
  }

  /// Saves the typed API key for the selected harness. One save runs at a time
  /// across the panel, a failure keeps the exact provider and key for Try
  /// again, and a reply clears the field only while it still holds the saved
  /// key for the harness that is still on screen.
  async function saveApiKey(replay?: ApiKeySavePayload) {
    const payload = replay ?? { provider: selected, key: apiKey };
    if (!payload.provider || !payload.key) return;
    const requestId = apiKeySave.begin(payload.provider, payload);
    if (requestId === null) return;
    try {
      await request("auth-api-key", {
        provider: payload.provider,
        key: payload.key,
      });
      if (!apiKeySave.isCurrent(requestId)) return;
      apiKeySave.done(requestId);
      if (
        selectedRef.current === payload.provider &&
        apiKeyLatest.current === payload.key
      ) {
        apiKeyLatest.current = "";
        setApiKey("");
      }
      void refreshHarnesses().catch(() => undefined);
    } catch (caught) {
      if (apiKeySave.isCurrent(requestId)) {
        apiKeySave.fail(requestId, String(caught));
      }
    }
  }

  function retrySaveApiKey() {
    const replay = apiKeyView.retry;
    if (replay !== null) void saveApiKey(replay);
  }

  /// Applies the reply target and saved draft a successful delivery consumed,
  /// on screen or after the run left it: the host took the prompt, so a
  /// reopened thread must not restore it and the reply strip must not quote
  /// the same message twice. A newer draft or reply target survives.
  function settleDelivery(
    delivery: ComposerSendDelivery,
    owned: { draftKey: string; draft: string } | null,
  ) {
    if (owned && owned.draft) {
      clearDraftIf(owned.draftKey, owned.draft);
      clearDeliveredPrompt(owned, delivery.sourceKey);
    }
    if (delivery.reply) clearReplyTarget(delivery.reply.scope, delivery.reply.id, delivery.reply.claim);
  }

  /// Clears the composer text a successful delivery consumed: only the draft
  /// slot the send came from still holds it. That slot is the created thread,
  /// the thread the send went to, or the New thread draft row ("new" or an
  /// unsent row) the user reopened before the reply landed. A newer draft, a
  /// different New thread draft row, or another thread's text survives even
  /// when it happens to read the same.
  function clearDeliveredPrompt(
    owned: { draftKey: string; draft: string },
    sourceKey: string,
  ) {
    if (promptLatest.current !== owned.draft) return;
    const activeSlot = composerDraftKey();
    if (activeSlot !== owned.draftKey && activeSlot !== sourceKey) return;
    setPrompt("");
    setComposerExpanded(false);
  }

  /// Sends the delivery request for one run and applies its result while the
  /// run is still on screen. The delivery is the exact payload a failure keeps
  /// so Try again replays the same request (same idempotency key) instead of
  /// sending the prompt twice.
  async function runDelivery(requestId: number, delivery: ComposerSendDelivery) {
    const live = () => composerSend.isCurrent(requestId);
    if (delivery.command === "queue-add") {
      await request("queue-add", {
        thread: delivery.threadId,
        text: delivery.text,
        idempotency_key: delivery.idempotencyKey,
      });
      const owned = composerSend.draftOf(requestId);
      settleDelivery(delivery, owned);
      if (live()) applyFollow({ type: "send" });
      // The queue write only stores the prompt: drain the thread even after
      // the user moved on, so the accepted message is not left waiting.
      const entries = await refreshQueue(delivery.threadId);
      if (entries.length > 0) {
        const outcome = await drainNext(delivery.threadId);
        if (live()) {
          if (outcome === "drained") {
            startTurnPoll(true);
          } else if (
            outcome === "busy" ||
            outcome === "transport" ||
            outcome === null
          ) {
            applyTurnPoll(ensureTurnPoll(turnPollRef.current, Date.now()));
          }
        }
      }
      void refreshThreads();
      return;
    }
    await request("submit", {
      thread: delivery.threadId,
      text: delivery.text,
      skip_handoff: delivery.skipHandoff,
      idempotency_key: delivery.idempotencyKey,
    });
    const owned = composerSend.draftOf(requestId);
    settleDelivery(delivery, owned);
    if (live()) {
      applyFollow({ type: "send" });
      pendingSubmit.current = { threadId: delivery.threadId, text: delivery.text };
      startTurnPoll(true);
    }
    void refreshThreads();
  }

  /// Delivers one prompt to the active thread, creating the thread for a
  /// first message. Once the host write starts the send is committed: a reply
  /// that lands after the user moved to another thread still finishes the
  /// host turn, but never touches the screen.
  async function deliver(
    text: string,
    skipHandoff: boolean,
    requestId: number,
    reply: ComposerSendReply | null,
  ) {
    const live = () => composerSend.isCurrent(requestId);
    // The draft slot this send came from: the thread's draft, or the New
    // thread draft row ("new" or an unsent row) that will create a thread.
    const source = composerSend.draftOf(requestId);
    let target = thread;
    if (!target) {
      const created = await request<{ thread: Thread }>("thread-create", {
        cwd: cwd || undefined,
        provider: selected,
        model: model || undefined,
        effort: requestedEffort(effort),
        permission_mode: draftPermission,
        title: "Browser thread",
      });
      target = created.thread;
      composerSend.thread(requestId, target.id);
      // The created thread owns the prompt now, so the New thread draft slot
      // it was sent from must not come back — even after the user moved on.
      clearDraftIf(source?.draftKey ?? "new", source?.draft ?? "");
      if (live()) {
        activeThreadIdRef.current = target.id;
        cursor.current = 0;
        setMessages([]);
        setLive("");
        setLiveReasoning("");
        clearSubagentRoster();
        setViewTarget(target.id, target.cwd ?? cwd);
        resetPanelData();
        setThread(target);
        void chrome.storage.local.set({ thread: target });
      }
    }
    const delivery: ComposerSendDelivery = {
      command: shouldQueueSubmit({
        turnRunning,
        pendingSubmit: pendingSubmit.current?.threadId === target.id,
        queueLength: queue.length,
      })
        ? "queue-add"
        : "submit",
      threadId: target.id,
      text,
      skipHandoff,
      idempotencyKey: crypto.randomUUID(),
      reply,
      sourceKey: source?.draftKey ?? target.id,
    };
    composerSend.delivery(requestId, delivery);
    if (live()) {
      clearDraft(target.id);
      setAttachments([]);
      attachmentStage.reset();
      attachStageFiles.current = null;
      setTurnNotice(null);
      setRetryable([]);
    }
    await runDelivery(requestId, delivery);
  }

  async function deliverHandoff(skipHandoff: boolean) {
    const pending = composerSend.state.handoff;
    if (!pending) return;
    const requestId = composerSend.confirmHandoff(
      promptLatest.current || pending.prompt,
    );
    if (requestId === null) return;
    setError(null);
    try {
      await deliver(pending.prompt, skipHandoff, requestId, pending.reply);
      const current = composerSend.isCurrent(requestId);
      composerSend.done(requestId);
      if (!current) return;
    } catch (caught) {
      const failed = composerSend.fail(requestId, String(caught));
      if (failed) restoreDraft(failed.draftKey, failed.draft);
    }
  }

  async function expandTabMentions(
    text: string,
  ): Promise<{ text: string; omitted: number }> {
    const ids = [...new Set(findTabMentions(text).map((mention) => mention.id))];
    if (ids.length === 0) return { text, omitted: 0 };
    const tabs = await readTabs();
    const byId = new Map(tabs.map((tab) => [tab.id, tab]));
    const mentioned: TabInfo[] = [];
    const blocks: string[] = [];
    let omitted = 0;
    const perBlock = Math.min(
      TAB_MENTION_BLOCK_BYTES,
      Math.floor(TAB_MENTION_TOTAL_BYTES / ids.length),
    );
    const omitBlock = (tab: TabInfo, reason: string) => {
      omitted += 1;
      blocks.push(
        tabContextBlock({
          ref: tabContextRef(),
          title: tab.title,
          url: tab.url,
          text: "",
          truncated: false,
          injectionSignals: [],
          omitted: reason,
        }),
      );
    };
    for (const id of ids) {
      const tab = byId.get(id);
      if (!tab) {
        throw new Error(`Tab ${id} is no longer open; remove @tab:${id} and try again`);
      }
      mentioned.push(tab);
      const origin = originOf(tab.url);
      if (!origin) {
        omitBlock(tab, "this page cannot be read");
        continue;
      }
      if (!grants.includes(origin)) {
        omitBlock(tab, `page access is not granted for ${origin}`);
        continue;
      }
      try {
        const snapshot = await readTab(tab);
        blocks.push(
          tabContextBlock({
            ref: tabContextRef(),
            title: snapshot.title || tab.title,
            url: snapshot.url,
            text: snapshot.text,
            truncated: snapshot.truncated,
            injectionSignals: snapshot.injection_signals,
            maxBytes: perBlock,
          }),
        );
      } catch (caught) {
        omitBlock(tab, String(caught));
      }
    }
    await auditTabs(mentioned).catch(() => undefined);
    return { text: withTabContexts(text, blocks), omitted };
  }

  function tabMentionNotice(omitted: number): string {
    return omitted === 1
      ? "One mentioned tab was sent without its page content; grant the origin in Browser to include it."
      : `${omitted} mentioned tabs were sent without page content; grant the origins in Browser to include them.`;
  }

  async function send(override?: string) {
    const outboundText = override ?? prompt;
    if (!selected || !outboundText.trim() || attachmentStage.busy()) return;
    const requestId = composerSend.begin(composerDraftKey(), outboundText);
    if (requestId === null) return;
    setError(null);
    if (!providerOnboardingDismissed && !thread && messages.length === 0) {
      dismissProviderOnboarding();
    }
    try {
      const expanded = await expandTabMentions(withAttachmentMarkers(outboundText, attachments));
      if (!composerSend.isCurrent(requestId)) return;
      const pendingReply = replyTarget;
      const claimed = beginReplyClaim(replyClaims.current, replyScope, pendingReply);
      replyClaims.current = claimed.state;
      const reply = claimed.reply;
      const outbound = pendingReply
        ? withReplyQuote(expanded.text, pendingReply, agentLabelFor(selected))
        : expanded.text;
      const direct = !shouldQueueSubmit({
        turnRunning,
        pendingSubmit: Boolean(thread && pendingSubmit.current?.threadId === thread.id),
        queueLength: queue.length,
      });
      if (thread && messages.length > 0 && direct) {
        composerSend.checking(requestId);
        const preview = await request<HandoffPreview>("handoff-preview", {
          thread: thread.id,
          prompt: outbound,
        });
        if (!composerSend.isCurrent(requestId)) return;
        if (preview.needed) {
          composerSend.awaiting(requestId, {
            payload: preview.payload ?? "",
            unseen: preview.unseen,
            prompt: outbound,
            reply,
          });
          if (expanded.omitted > 0) setTurnNotice(tabMentionNotice(expanded.omitted));
          return;
        }
      }
      composerSend.delivering(requestId);
      await deliver(outbound, false, requestId, reply);
      const current = composerSend.isCurrent(requestId);
      composerSend.done(requestId);
      if (!current) return;
      if (expanded.omitted > 0) setTurnNotice(tabMentionNotice(expanded.omitted));
    } catch (caught) {
      const failed = composerSend.fail(requestId, String(caught));
      if (failed) restoreDraft(failed.draftKey, failed.draft);
    }
  }

  /// Try again on the inline send failure: a failed delivery replays its exact
  /// request (same idempotency key, no second handoff check); a failure before
  /// the host write starts the send from the composer again.
  function retryComposerSendAction() {
    const retry = composerSend.retry();
    if (retry === null) return;
    setError(null);
    if (retry.kind === "send") {
      void send(retry.draft);
      return;
    }
    void (async () => {
      try {
        await runDelivery(retry.requestId, retry.delivery);
        composerSend.done(retry.requestId);
      } catch (caught) {
        const failed = composerSend.fail(retry.requestId, String(caught));
        if (failed) restoreDraft(failed.draftKey, failed.draft);
      }
    })();
  }

  function runOrchestrationDemo() {
    dismissProviderOnboarding();
    void send(
      "Run an orchestration demo: dispatch three parallel subagents, one per approach, to compare three ways to split a small utilities folder, then summarize their findings in one short answer.",
    );
  }

  const projectKey = activeProjectRoot || activeCwd;
  const gitCwd = cwd.trim() || thread?.cwd || "";
  const gitView = gitSettingsView(gitSettings.state, gitCwd);
  const projectView = formSaveView(projectSave.state, projectKey);
  const launchView = formSaveView(launchSave.state, LAUNCH_SAVE_KEY);
  const apiKeyView = formSaveView(apiKeySave.state, selected);

  useEffect(() => {
    fileOpenSeq.current += 1;
    filesPanel.reset();
    setFileQuery("");
    setCollapsedFolders([]);
    setFilePreview(null);
    setFileOpening(null);
    setFileOpenError(null);
    setGrepQuery("");
    fileEdit.close();
    fileCreate.reset();
  }, [activeCwd, filesScope]);

  const composerAttachmentScope = attachmentStageScope(
    thread?.id ?? null,
    thread?.cwd ?? cwd,
  );

  useEffect(() => {
    attachmentStage.reset();
    attachStageFiles.current = null;
    setAttachments([]);
  }, [composerAttachmentScope]);

  useEffect(() => {
    if (workspaceSection === "browser") return;
    tabActions.reset();
    tabList.reset();
  }, [workspaceSection]);

  useEffect(() => {
    if (!workspaceReady || workspaceSection !== "browser" || chooseProjectView) return;
    if (tabList.state.phase !== "idle") return;
    void loadTabList();
  }, [workspaceReady, workspaceSection, chooseProjectView, tabList.state.phase]);

  const fileFilterActive = fileQuery.trim().length > 0;
  const fileTree = useMemo(() => {
    const filterText = fileQuery.trim();
    const base = filesView.listing?.files ?? [];
    const paths =
      filterText === ""
        ? base
        : filesView.search && filesView.search.query === filterText
          ? filesView.search.files
          : filterFilePaths(base, filterText);
    return {
      ...buildFileTree(paths, new Set(collapsedFolders), filterText !== ""),
      allDirectories: directoryPaths(paths),
    };
  }, [collapsedFolders, fileQuery, filesView.listing, filesView.search]);
  const allFoldersCollapsed =
    fileTree.allDirectories.length > 0 &&
    fileTree.allDirectories.every((dir) => collapsedFolders.includes(dir));

  function toggleFolder(path: string) {
    setCollapsedFolders((current) =>
      current.includes(path) ? current.filter((entry) => entry !== path) : [...current, path],
    );
  }

  useEffect(() => {
    if (!workspaceReady || !gitCwd) {
      gitSettings.reset();
      return;
    }
    const requestId = gitSettings.beginLoad(gitCwd);
    if (requestId !== null) void runGitLoad(requestId);
  }, [workspaceReady, gitCwd]);

  useEffect(() => {
    if (thread) return;
    const settings = projectSettings[projectKey];
    if (!settings) return;
    if (settings.model) setModel(settings.model);
    if (settings.effort) setEffort(settings.effort);
  }, [projectKey, projectSettings, thread]);

  useEffect(() => {
    projectSave.reset();
  }, [projectKey]);

  useEffect(() => {
    setProjectForm(
      projectSettings[projectKey] ?? { name: "", model: "", effort: "" },
    );
  }, [projectKey, projectSettings]);

  useEffect(() => {
    setLaunchForm(launchDefaults);
  }, [launchDefaults]);

  useEffect(() => {
    if (workspaceReady && rightPanelOpen && rightPanelTab === "agents") {
      void loadSessions();
    }
  }, [workspaceReady, rightPanelOpen, rightPanelTab]);

  useEffect(() => {
    if (!workspaceReady || !rightPanelOpen || rightPanelTab !== "worker" || !workerRun) return;
    const live = workerRun.tasks.some((task) => {
      const state = workerPaneState(task.status);
      return state === "running" || state === "queued";
    });
    if (!live) return;
    const timer = window.setInterval(() => {
      void request<{ runs: OrchestrationRun[] }>("orchestration-runs", { limit: 10 })
        .then((page) => setRuns(page.runs))
        .catch(() => undefined);
    }, 2000);
    return () => window.clearInterval(timer);
  }, [workspaceReady, rightPanelOpen, rightPanelTab, workerRun]);

  useEffect(() => {
    if (!workspaceReady || !rightPanelOpen || rightPanelTab !== "checks") return;
    if (!checksView.needsLoad) return;
    const cleanCwd = (thread?.cwd ?? cwd).trim();
    void refreshChecks(cleanCwd, thread?.id ?? null);
  }, [
    workspaceReady,
    rightPanelOpen,
    rightPanelTab,
    thread?.id,
    thread?.cwd,
    cwd,
    checksView.needsLoad,
  ]);

  useEffect(() => {
    const viewingFiles =
      workspaceReady &&
      (workspaceSection === "files" ||
        (rightPanelOpen && rightPanelTab === "files"));
    if (!viewingFiles) return;
    if (!filesView.needsLoad) return;
    void loadFiles();
  }, [
    workspaceReady,
    workspaceSection,
    rightPanelOpen,
    rightPanelTab,
    filesScope,
    filesView.needsLoad,
  ]);

  useEffect(() => {
    const viewingChanges =
      workspaceReady &&
      (workspaceSection === "changes" ||
        (rightPanelOpen &&
          (rightPanelTab === "changes" || rightPanelTab === "checks")));
    if (!viewingChanges || !gitWorkflowView.needsLoad) return;
    const cleanCwd = (thread?.cwd ?? cwd).trim();
    void refreshGitWorkflowStatus(cleanCwd, thread?.id ?? null);
  }, [
    workspaceReady,
    workspaceSection,
    rightPanelOpen,
    rightPanelTab,
    thread?.id,
    thread?.cwd,
    cwd,
    gitWorkflowView.needsLoad,
  ]);

  useEffect(() => {
    if (!workspaceReady) return;
    const cleanCwd = (thread?.cwd ?? cwd).trim();
    const targetKey = thread?.id ? `thread:${thread.id}` : cleanCwd ? `cwd:${cleanCwd}` : "";
    if (!targetKey || targetKey === branchLoadedKey.current) return;
    branchLoadedKey.current = targetKey;
    setBranchOpen(false);
    setBranchList(null);
    branchListLoad.reset();
    branchListRetry.current = { query: "", cwd: "" };
    branchSwitch.reset();
    const timer = window.setTimeout(() => void refreshBranches("", cleanCwd), 200);
    return () => window.clearTimeout(timer);
  }, [workspaceReady, thread?.id, thread?.cwd, cwd]);

  useEffect(() => {
    localImportScan.clearFailure();
  }, [activeCwd]);

  useEffect(() => {
    if (paletteOpen) return;
    setPaletteQuery("");
    setPaletteFiles([]);
    setPaletteGrep([]);
    setPaletteSearching(false);
  }, [paletteOpen]);

  useEffect(() => {
    if (!paletteOpen) return;
    const query = paletteQuery.trim();
    const threadId = thread?.id;
    if (!threadId || query.length < 2) {
      setPaletteFiles([]);
      setPaletteGrep([]);
      setPaletteSearching(false);
      return;
    }
    let active = true;
    setPaletteSearching(true);
    const timer = window.setTimeout(() => {
      void Promise.all([
        request<FileListing>("files", { thread: threadId, query, limit: 8 }),
        request<GrepListing>("grep", { thread: threadId, query, limit: 8 }),
      ])
        .then(([files, grep]) => {
          if (!active) return;
          setPaletteFiles(files.files);
          setPaletteGrep(grep.matches);
        })
        .catch(() => {
          if (!active) return;
          setPaletteFiles([]);
          setPaletteGrep([]);
        })
        .finally(() => {
          if (active) setPaletteSearching(false);
        });
    }, 150);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [paletteOpen, paletteQuery, thread?.id]);

  const toggleToolGroups = () => {
    captureScrollAnchor();
    setToolGroupsExpanded((current) => !current);
    setToolGroupOverrides({});
  };

  const toggleToolGroup = (key: string) => {
    captureScrollAnchor();
    setToolGroupOverrides((current) => ({
      ...current,
      [key]: !(current[key] ?? toolGroupsExpanded),
    }));
  };

  useEffect(() => {
    const onPopState = (event: PopStateEvent) => {
      const threadId =
        typeof event.state?.batonThread === "string" ? event.state.batonThread : null;
      if (threadId) {
        void openThreadById(threadId, false);
      } else {
        resetThread();
      }
    };
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  }, [threads]);

  useEffect(() => {
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (
        (event.metaKey || event.ctrlKey) &&
        !event.altKey &&
        event.key.toLowerCase() === "b"
      ) {
        event.preventDefault();
        captureScrollAnchor();
        setSidebarOpen((current) => {
          const next = !current;
          void chrome.storage.local.set({ sidebarOpen: next });
          return next;
        });
      }
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setPaletteOpen((current) => !current);
      }
      // Ctrl+T expands tool calls like the TUI. Chrome keeps Ctrl+T and Cmd+T
      // for a new tab, so the workspace also accepts Alt+Shift+T.
      if (
        (event.metaKey || event.ctrlKey) &&
        !event.altKey &&
        !event.shiftKey &&
        event.key.toLowerCase() === "t"
      ) {
        event.preventDefault();
        toggleToolGroups();
      }
      if (event.altKey && event.shiftKey && event.code === "KeyT") {
        event.preventDefault();
        toggleToolGroups();
      }
      // Option changes event.key on macOS, so Alt shortcuts match the physical key code.
      if ((event.metaKey || event.ctrlKey) && event.altKey && event.code === "KeyB") {
        event.preventDefault();
        toggleRightPanel();
      }
      if ((event.metaKey || event.ctrlKey) && event.key === "[") {
        event.preventDefault();
        window.history.back();
      }
      if ((event.metaKey || event.ctrlKey) && event.key === "]") {
        event.preventDefault();
        window.history.forward();
      }
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "f") {
        event.preventDefault();
        revealWorkspace("threads");
        setFindOpen(true);
      }
      if (event.altKey && event.key === "ArrowRight") {
        event.preventDefault();
        cycleThread(1);
      }
      if (event.altKey && event.key === "ArrowLeft") {
        event.preventDefault();
        cycleThread(-1);
      }
      if ((event.metaKey || event.ctrlKey) && event.shiftKey && /^[1-9]$/.test(event.key)) {
        event.preventDefault();
        openThreadAt(Number(event.key) - 1);
      }
      if (event.altKey && !event.shiftKey && event.code === "KeyT") {
        event.preventDefault();
        toggleTerminalPanel();
      }
      if (event.altKey && event.code === "KeyL") {
        event.preventDefault();
        toggleRightPanel();
      }
      if ((event.metaKey || event.ctrlKey) && event.shiftKey && event.code === "KeyE") {
        event.preventDefault();
        revealWorkspace("files", "files-heading");
      }
      if ((event.metaKey || event.ctrlKey) && event.shiftKey && event.code === "KeyG") {
        event.preventDefault();
        revealWorkspace("changes", "changes-heading");
      }
      if (event.altKey && event.code === "KeyN") {
        event.preventDefault();
        startNewThread();
      }
      if (event.altKey && event.code === "KeyF") {
        event.preventDefault();
        document.querySelector<HTMLInputElement>('input[name="fileQuery"]')?.focus();
      }
      if (event.altKey && event.code === "KeyG") {
        event.preventDefault();
        document.querySelector<HTMLInputElement>('input[name="grepQuery"]')?.focus();
      }
      if (event.altKey && event.code === "KeyM") {
        event.preventDefault();
        document.querySelector<HTMLSelectElement>('select[name="model"]')?.focus();
      }
      if (event.altKey && event.code === "KeyS") {
        event.preventDefault();
        document.getElementById("settings-heading")?.scrollIntoView();
      }
      if (event.altKey && event.code === "KeyA") {
        event.preventDefault();
        document.getElementById("activity-heading")?.scrollIntoView();
      }
      if (event.altKey && event.code === "KeyC") {
        event.preventDefault();
        revealWorkspace("changes", "changes-heading");
      }
      if (event.altKey && event.code === "KeyU") {
        event.preventDefault();
        revealWorkspace("usage", "usage-heading");
      }
      if (event.altKey && event.code === "KeyI") {
        event.preventDefault();
        revealWorkspace("skills", "skills-mcp-heading");
      }
      if (event.altKey && event.code === "KeyO") {
        event.preventDefault();
        revealWorkspace("automations", "automations-heading");
      }
      if (event.altKey && event.code === "KeyK") {
        event.preventDefault();
        revealWorkspace("tasks", "tasks-heading");
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  });

  useEffect(() => {
    if (paletteOpen) {
      paletteReturnFocus.current = document.activeElement as HTMLElement | null;
    }
  }, [paletteOpen]);

  const slashCommands = [
    {
      id: "terminal",
      label: "/terminal",
      icon: <InputIcon aria-hidden width={12} height={12} />,
      action: openTerminalPanel,
    },
    {
      id: "files",
      label: "/files",
      icon: <FileIcon aria-hidden width={12} height={12} />,
      action: () => revealWorkspace("files", "files-heading"),
    },
    {
      id: "activity",
      label: "/activity",
      icon: <ActivityLogIcon aria-hidden width={12} height={12} />,
      action: () => revealWorkspace("activity", "activity-heading"),
    },
    {
      id: "changes",
      label: "/changes",
      icon: <CodeIcon aria-hidden width={12} height={12} />,
      action: () => revealWorkspace("changes", "changes-heading"),
    },
    {
      id: "usage",
      label: "/usage",
      icon: <BarChartIcon aria-hidden width={12} height={12} />,
      action: () => revealWorkspace("usage", "usage-heading"),
    },
    {
      id: "skills",
      label: "/skills",
      icon: <CubeIcon aria-hidden width={12} height={12} />,
      action: () => revealWorkspace("skills", "skills-mcp-heading"),
    },
    {
      id: "automations",
      label: "/automations",
      icon: <ClockIcon aria-hidden width={12} height={12} />,
      action: () => revealWorkspace("automations", "automations-heading"),
    },
    {
      id: "tasks",
      label: "/tasks",
      icon: <CheckboxIcon aria-hidden width={12} height={12} />,
      action: () => revealWorkspace("tasks", "tasks-heading"),
    },
    {
      id: "browser",
      label: "/browser",
      icon: <GlobeIcon aria-hidden width={12} height={12} />,
      action: () => revealWorkspace("browser", "tabs-heading"),
    },
    {
      id: "openbrowser",
      label: "/openbrowser",
      icon: <RocketIcon aria-hidden width={12} height={12} />,
      action: () => revealWorkspace("openbrowser", "openbrowser-heading"),
    },
    {
      id: "settings",
      label: "/settings",
      icon: <GearIcon aria-hidden width={12} height={12} />,
      action: () => revealWorkspace("settings", "settings-heading"),
    },
    {
      id: "goal",
      label: "/goal",
      icon: <TargetIcon aria-hidden width={12} height={12} />,
      action: () => {
        if (!thread) {
          setError("Choose or start a thread before setting a goal");
          return;
        }
        setGoalMenuOpen(true);
      },
    },
    {
      id: "find",
      label: "/find",
      icon: <MagnifyingGlassIcon aria-hidden width={12} height={12} />,
      action: () => {
        revealWorkspace("threads");
        setFindOpen(true);
      },
    },
    {
      id: "new",
      label: "/new",
      icon: <PlusIcon aria-hidden width={12} height={12} />,
      action: startNewThread,
    },
    {
      id: "delete",
      label: "/delete",
      icon: <TrashIcon aria-hidden width={12} height={12} />,
      action: openThreadDeleteForActive,
    },
  ];
  const slashQuery = prompt.startsWith("/") && !prompt.includes(" ") ? prompt : "";
  const slashMatches = slashQuery
    ? slashCommands.filter((command) => command.label.startsWith(slashQuery))
    : [];
  const rawMention =
    slashMatches.length === 0 ? activeFileMention(prompt, promptCursor) : null;
  const activeMention =
    rawMention && mentionDismissedAt !== rawMention.start ? rawMention : null;
  const mentionOpen = Boolean(activeMention);
  const mentionSession = activeMention
    ? mentionSearchSession(
        activeMention.start,
        activeMention.query,
        mentionSearchScope(thread?.id, thread?.cwd ?? cwd),
      )
    : null;
  const mentionView = mentionSearchView(mentionSearch.state, mentionSession);
  const mentionOptions: (
    | { kind: "tab"; tab: TabInfo }
    | { kind: "file"; path: string }
  )[] = activeMention
    ? [
        ...mentionView.tabs.map((tab) => ({ kind: "tab" as const, tab })),
        ...mentionView.files.map((path) => ({ kind: "file" as const, path })),
      ]
    : [];
  const mentionActiveIndex =
    mentionOptions.length === 0 ? 0 : Math.min(mentionIndex, mentionOptions.length - 1);
  const rawSkillMention =
    slashMatches.length === 0 ? activeSkillMention(prompt, promptCursor) : null;
  const activeSkillMentionToken =
    rawSkillMention && skillMentionDismissedAt !== rawSkillMention.start
      ? rawSkillMention
      : null;
  const skillMentionOpen = Boolean(activeSkillMentionToken);
  const skillMentionOptions = activeSkillMentionToken
    ? filterMentionSkills(
        localImport?.skills ?? [],
        activeSkillMentionToken.query,
        selected,
      )
    : [];
  const skillMentionActiveIndex =
    skillMentionOptions.length === 0
      ? 0
      : Math.min(skillMentionIndex, skillMentionOptions.length - 1);

  useEffect(() => {
    if (!rawMention && mentionDismissedAt !== null) {
      setMentionDismissedAt(null);
    }
  }, [rawMention, mentionDismissedAt]);

  useEffect(() => {
    if (!rawSkillMention && skillMentionDismissedAt !== null) {
      setSkillMentionDismissedAt(null);
    }
  }, [rawSkillMention, skillMentionDismissedAt]);

  useEffect(() => {
    if (activeSkillMentionToken) setSkillMentionIndex(0);
  }, [activeSkillMentionToken?.start, activeSkillMentionToken?.query]);

  function launchMentionFiles(session: MentionSearchSession, requestId: number) {
    const args = mentionFilesArgs(session);
    if (!args) return;
    void request<FileListing>("files", args).then(
      (result) => mentionSearch.filesDone(requestId, result.files),
      (caught) => mentionSearch.filesFailed(requestId, errorText(caught)),
    );
  }

  function retryMentionTabs() {
    const requestId = mentionSearch.retryTabs();
    if (requestId === null) return;
    void readTabs().then(
      (tabs) => mentionSearch.tabsDone(requestId, tabs),
      () => mentionSearch.tabsFailed(requestId, "Could not read browser tabs."),
    );
  }

  function retryMentionFiles() {
    if (mentionSession === null) return;
    const requestId = mentionSearch.retryFiles();
    if (requestId === null) return;
    launchMentionFiles(mentionSession, requestId);
  }

  useEffect(() => {
    if (mentionSession === null) {
      mentionSearch.reset();
      return;
    }
    const requestId = mentionSearch.begin(mentionSession);
    if (requestId === null) return;
    void readTabs().then(
      (tabs) => mentionSearch.tabsDone(requestId, tabs),
      () => mentionSearch.tabsFailed(requestId, "Could not read browser tabs."),
    );
  }, [mentionSession?.key]);

  useEffect(() => {
    if (mentionSession === null) return;
    const requestId = mentionSearch.updateQuery(mentionSession.query);
    if (requestId === null) return;
    const session = mentionSession;
    const timer = window.setTimeout(() => launchMentionFiles(session, requestId), 60);
    return () => window.clearTimeout(timer);
  }, [mentionSession?.key, mentionSession?.query]);

  useEffect(() => {
    if (mentionSession !== null) setMentionIndex(0);
  }, [mentionSession?.key, mentionSession?.query]);

  function insertMentionValue(value: string) {
    if (!activeMention) return;
    const next = applyMention(prompt, activeMention, value);
    setPrompt(next.prompt);
    composerSend.promptEdited();
    setPromptCursor(next.cursor);
    placePromptCaret(next.prompt, next.cursor);
    mentionSearch.reset();
    setMentionIndex(0);
    saveDraft(composerDraftKey(), next.prompt);
  }

  function insertMention(path: string) {
    insertMentionValue(path);
  }

  async function insertTabMention(tab: TabInfo) {
    const origin = originOf(tab.url);
    if (origin && !grants.includes(origin)) {
      // Granting page access waits on the host while the user can edit the
      // prompt or move to another draft slot, so the mention applies only
      // while the composer it was picked from is still on screen unchanged.
      const slot = composerDraftKey();
      const draft = prompt;
      setTurnNotice(null);
      try {
        await grantOrigin(origin);
        await refreshGrants();
      } catch {
        setTurnNotice(`Page access was not granted for ${origin}; the tab mention was cancelled.`);
        return;
      }
      if (composerDraftKey() !== slot || promptLatest.current !== draft) return;
    }
    insertMentionValue(tabMentionValue(tab));
  }

  /// Dictation: one explicit lifecycle per composer scope. The mic request
  /// waits on the browser prompt, the recording captures 16 kHz mono WAV, and
  /// the host `speech-transcribe` reply inserts at the saved caret only while
  /// the same composer slot and draft are still on screen.
  function setVoiceState(next: VoiceInputState) {
    voiceRef.current = next;
    setVoice(next);
  }

  async function startDictation() {
    const snapshot = {
      owner: composerDraftKey(),
      draft: promptLatest.current,
      caret: promptCursor,
    };
    const began = beginVoice(voiceRef.current, snapshot);
    if (!began.started || began.requestId === null) return;
    const requestId = began.requestId;
    setVoiceState(began.state);
    try {
      const capture = await startVoiceCapture({ onLimit: () => stopDictation() });
      const current = voiceRef.current;
      if (current.requestId !== requestId || current.phase !== "requesting") {
        capture.cancel();
        return;
      }
      voiceCaptureRef.current = capture;
      setVoiceState(voiceRecordingStarted(current, requestId, Date.now()));
    } catch (caught) {
      const current = voiceRef.current;
      if (current.requestId !== requestId) return;
      setVoiceState(
        voiceRequestFailed(current, requestId, microphoneErrorText(caught), null),
      );
    }
  }

  function stopDictation() {
    const current = voiceRef.current;
    if (current.phase !== "recording") return;
    const capture = voiceCaptureRef.current;
    voiceCaptureRef.current = null;
    let clip = null;
    try {
      clip = capture?.stop() ?? null;
    } catch {
      clip = null;
    }
    const stopped = voiceRecordingStopped(current, current.requestId, clip, Date.now());
    setVoiceState(stopped);
    if (stopped.phase === "transcribing") {
      void transcribeVoiceDictation(stopped.requestId, stopped.audio, stopped.mime);
    }
  }

  async function transcribeVoiceDictation(
    requestId: number,
    audio: string | null,
    mime: string | null,
  ) {
    if (audio === null || mime === null) return;
    try {
      const result = await request<{ text?: string }>("speech-transcribe", {
        audio_base64: audio,
        mime,
      });
      const current = voiceRef.current;
      if (current.requestId !== requestId || current.phase !== "transcribing") return;
      const owner = composerDraftKey();
      const insertion = voiceInsertion(
        current.snapshot,
        { owner, draft: promptLatest.current },
        typeof result?.text === "string" ? result.text : "",
      );
      setVoiceState(voiceTranscriptionDone(current, requestId));
      if (insertion === null) return;
      setPrompt(insertion.draft);
      promptLatest.current = insertion.draft;
      composerSend.promptEdited();
      setPromptCursor(insertion.caret);
      placePromptCaret(insertion.draft, insertion.caret);
      saveDraft(owner, insertion.draft);
    } catch (caught) {
      const current = voiceRef.current;
      if (current.requestId !== requestId || current.phase !== "transcribing") return;
      setVoiceState(
        voiceTranscriptionFailed(
          current,
          requestId,
          errorText(caught),
          voiceErrorHint(caught),
        ),
      );
    }
  }

  function retryDictation() {
    const state = voiceRef.current;
    if (state.phase !== "error") return;
    if (state.audio !== null && state.mime !== null) {
      const retried = retryVoice(state);
      if (!retried.started || retried.requestId === null) return;
      setVoiceState(retried.state);
      void transcribeVoiceDictation(
        retried.requestId,
        retried.state.audio,
        retried.state.mime,
      );
      return;
    }
    void startDictation();
  }

  function cancelDictation() {
    const capture = voiceCaptureRef.current;
    voiceCaptureRef.current = null;
    capture?.cancel();
    setVoiceState(cancelVoice(voiceRef.current));
  }

  // A dictation belongs to the composer it started in. Another workspace
  // section, the chooser, or the helper view unmounts the Stop and Cancel
  // controls, and switching threads or the New thread draft slot changes its
  // owner, so either change releases the microphone and drops a pending reply
  // instead of transcribing unseen.
  const composerHidden =
    chooseProjectView ||
    helperVisible ||
    workspaceSection !== "threads" ||
    (minimalShell && !firstRunReady);
  useEffect(() => {
    const current = voiceRef.current;
    if (current.phase === "idle") return;
    const owner = composerDraftKey();
    if (composerHidden || (current.snapshot !== null && current.snapshot.owner !== owner)) {
      cancelDictation();
    }
  }, [composerHidden, thread?.id, prompt]);

  function insertSkillMention(name: string) {
    if (!activeSkillMentionToken) return;
    const next = applySkillMention(prompt, activeSkillMentionToken, name);
    setPrompt(next.prompt);
    composerSend.promptEdited();
    setPromptCursor(next.cursor);
    placePromptCaret(next.prompt, next.cursor);
    setSkillMentionIndex(0);
    saveDraft(composerDraftKey(), next.prompt);
  }

  function composerHasDraggedFiles(event: DragEvent<HTMLElement>) {
    return Array.from(event.dataTransfer?.types ?? []).includes("Files");
  }

  function handleComposerDragEnter(event: DragEvent<HTMLElement>) {
    if (!composerHasDraggedFiles(event)) return;
    event.preventDefault();
    composerDragDepth.current += 1;
    setComposerDragActive(true);
  }

  function handleComposerDragOver(event: DragEvent<HTMLElement>) {
    if (!composerHasDraggedFiles(event)) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = "copy";
  }

  function handleComposerDragLeave(event: DragEvent<HTMLElement>) {
    if (!composerHasDraggedFiles(event)) return;
    composerDragDepth.current = Math.max(0, composerDragDepth.current - 1);
    if (composerDragDepth.current === 0) setComposerDragActive(false);
  }

  function handleComposerDrop(event: DragEvent<HTMLElement>) {
    if (!composerHasDraggedFiles(event)) return;
    event.preventDefault();
    composerDragDepth.current = 0;
    setComposerDragActive(false);
    setComposerExpanded(true);
    void stageAttachments(event.dataTransfer.files);
  }
  const goalState = goalStateFromThread(thread);
  const goalBanner = goalBannerModel(thread, goalClock);
  const goalRow = thread ? goalActionRow(goalAction.state, thread.id) : null;
  const turnThreadId = thread?.id ?? "";
  const steerView = turnControlView(turnControl.state, turnThreadId, "steer");
  const interruptView = turnControlView(
    turnControl.state,
    turnThreadId,
    "interrupt",
  );
  const retryView = turnControlView(turnControl.state, turnThreadId, "retry");
  const permissionView = turnControlView(
    turnControl.state,
    turnThreadId,
    "permission",
  );

  const sendView = composerSendView(composerSend.state);
  const handoff = sendView.handoff;
  const sendControl = composerSendState({
    prompt,
    sending: sendView.sending,
    handoffBusy: sendView.handoffBusy,
    handoffPending: sendView.handoffPending,
    turnRunning,
    queueLength: queue.length,
    attaching: attachView.busy,
  });

  function focusSlashSuggestion(index: number) {
    const suggestions = Array.from(
      document.querySelectorAll<HTMLButtonElement>("[data-slash-command]"),
    );
    suggestions[index]?.focus();
  }

  function slashSuggestionKey(event: KeyboardEvent<HTMLButtonElement>) {
    const suggestions = Array.from(
      document.querySelectorAll<HTMLButtonElement>("[data-slash-command]"),
    );
    const index = suggestions.indexOf(event.currentTarget);
    if (event.key === "ArrowDown") {
      event.preventDefault();
      focusSlashSuggestion((index + 1) % suggestions.length);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      if (index <= 0) {
        document.querySelector<HTMLTextAreaElement>('textarea[name="prompt"]')?.focus();
      } else {
        focusSlashSuggestion(index - 1);
      }
    } else if (event.key === "Escape") {
      event.preventDefault();
      setPrompt("");
      composerSend.promptEdited();
      clearDraft(composerDraftKey());
      document.querySelector<HTMLTextAreaElement>('textarea[name="prompt"]')?.focus();
    }
  }

  const paletteIcons: Record<PaletteCommandId, ReactNode> = {
    "new-thread": <PlusIcon aria-hidden width={14} height={14} />,
    find: <MagnifyingGlassIcon aria-hidden width={14} height={14} />,
    resume: <ClockIcon aria-hidden width={14} height={14} />,
    "next-thread": <ArrowRightIcon aria-hidden width={14} height={14} />,
    "previous-thread": <ArrowLeftIcon aria-hidden width={14} height={14} />,
    steer: <ArrowUpIcon aria-hidden width={14} height={14} />,
    interrupt: <StopIcon aria-hidden width={14} height={14} />,
    retry: <ResetIcon aria-hidden width={14} height={14} />,
    "toggle-sidebar": <HamburgerMenuIcon aria-hidden width={14} height={14} />,
    "toggle-right-panel": <ColumnsIcon aria-hidden width={14} height={14} />,
    "open-terminal": <InputIcon aria-hidden width={14} height={14} />,
    "open-checks": <CheckboxIcon aria-hidden width={14} height={14} />,
    "open-worktrees": <LayersIcon aria-hidden width={14} height={14} />,
    "open-agents": <PersonIcon aria-hidden width={14} height={14} />,
    "new-tab": <PlusIcon aria-hidden width={14} height={14} />,
    "read-active": <GlobeIcon aria-hidden width={14} height={14} />,
    "read-tabs": <LayersIcon aria-hidden width={14} height={14} />,
    "focus-open-url": <ExternalLinkIcon aria-hidden width={14} height={14} />,
    "focus-search": <MagnifyingGlassIcon aria-hidden width={14} height={14} />,
    "open-workspace": <FrameIcon aria-hidden width={14} height={14} />,
    "open-files": <FileIcon aria-hidden width={14} height={14} />,
    "open-changes": <CodeIcon aria-hidden width={14} height={14} />,
    "open-usage": <BarChartIcon aria-hidden width={14} height={14} />,
    "open-activity": <ActivityLogIcon aria-hidden width={14} height={14} />,
    "open-browser": <GlobeIcon aria-hidden width={14} height={14} />,
    "open-skills": <CubeIcon aria-hidden width={14} height={14} />,
    "open-automations": <ClockIcon aria-hidden width={14} height={14} />,
    "open-tasks": <CheckboxIcon aria-hidden width={14} height={14} />,
    openbrowser: <RocketIcon aria-hidden width={14} height={14} />,
    "open-settings": <GearIcon aria-hidden width={14} height={14} />,
    "switch-account": <IdCardIcon aria-hidden width={14} height={14} />,
    "add-quick-command": <LightningBoltIcon aria-hidden width={14} height={14} />,
    "pop-out": <ExternalLinkIcon aria-hidden width={14} height={14} />,
    "delete-thread": <TrashIcon aria-hidden width={14} height={14} />,
  };

  const paletteActions: Record<PaletteCommandId, () => void> = {
    "new-thread": startNewThread,
    find: () => {
      revealWorkspace("threads");
      setFindOpen(true);
    },
    resume: () => resumeLocalSession(),
    "next-thread": () => cycleThread(1),
    "previous-thread": () => cycleThread(-1),
    steer: () => void steerRunning(),
    interrupt: () => void interruptRunning(),
    retry: () => {
      const turn = retryable[0]?.turn;
      if (turn) void retryTurn(turn);
    },
    "toggle-sidebar": toggleSidebar,
    "toggle-right-panel": toggleRightPanel,
    "open-terminal": openTerminalPanel,
    "open-checks": () => openRightPanel("checks"),
    "open-worktrees": () => openRightPanel("worktrees"),
    "open-agents": () => openRightPanel("agents"),
    "new-tab": () => void newTabNow(),
    "read-active": () => void readActivePage(),
    "read-tabs": () => void readTabsNow(),
    "focus-open-url": () => {
      openWorkspace();
      requestAnimationFrame(() =>
        document.querySelector<HTMLInputElement>('input[name="openUrl"]')?.focus(),
      );
    },
    "focus-search": () => {
      openWorkspace();
      requestAnimationFrame(() =>
        document.querySelector<HTMLInputElement>('input[name="openUrl"]')?.focus(),
      );
    },
    "open-workspace": () => openWorkspace(),
    "open-files": () => revealWorkspace("files", "files-heading"),
    "open-changes": () => revealWorkspace("changes", "changes-heading"),
    "open-usage": () => revealWorkspace("usage", "usage-heading"),
    "open-activity": () => revealWorkspace("activity", "activity-heading"),
    "open-browser": () => revealWorkspace("browser", "tabs-heading"),
    "open-skills": () => revealWorkspace("skills", "skills-mcp-heading"),
    "open-automations": () => revealWorkspace("automations", "automations-heading"),
    "open-tasks": () => revealWorkspace("tasks", "tasks-heading"),
    openbrowser: () => revealWorkspace("openbrowser", "openbrowser-heading"),
    "open-settings": () => revealWorkspace("settings", "settings-heading"),
    "switch-account": () => {
      revealWorkspace("settings", "settings-accounts");
      requestAnimationFrame(() =>
        document
          .querySelector<HTMLSelectElement>('select[name^="profile-"]')
          ?.focus(),
      );
    },
    "add-quick-command": () => {
      openWorkspace();
      requestAnimationFrame(() =>
        document.querySelector<HTMLInputElement>('input[name="quickLabel"]')?.focus(),
      );
    },
    "pop-out": popOut,
    "delete-thread": openThreadDeleteForActive,
  };

  const palettePlatform =
    typeof navigator !== "undefined" ? navigator.platform : "";
  const commands = PALETTE_COMMANDS.map((command) => {
    const spec: PaletteCommandSpec = command;
    return {
      id: command.id,
      label: command.label,
      group: command.group,
      icon: paletteIcons[command.id],
      hint: spec.shortcut
        ? shortcutLabel(spec.shortcut, palettePlatform)
        : undefined,
      action: paletteActions[command.id],
    };
  });
  const commandGroups = paletteGroups(commands);

  const usageChip = usageStatusChip(hostUsage);
  const status =
    bridge.kind === "connecting"
      ? "Contacting the local Baton host..."
      : bridge.kind === "connected"
        ? "Baton host reachable"
        : "Baton host not reachable";
  const environmentLabel =
    bridge.kind === "connected"
      ? "Local host"
      : bridge.kind === "connecting"
        ? "Connecting"
        : "Host offline";

  const agentNeedle = agentQuery.trim().toLowerCase();
  const agentThreads = threads.filter((entry) =>
    !agentNeedle ||
    [entry.title, entry.provider, entry.cwd].some((value) =>
      value.toLowerCase().includes(agentNeedle),
    ),
  );
  const agentSessions = sessions.filter((entry) =>
    !agentNeedle ||
    [entry.title, entry.provider, entry.cwd ?? ""].some((value) =>
      value.toLowerCase().includes(agentNeedle),
    ),
  );

  /// One Local sessions row shared by the Agents panel and the sidebar resume
  /// panel: the importing row keeps its spinner, a failed import leaves a
  /// plain error with a retry under that row, and a repeat click on the same
  /// row is dropped by the session controller.
  const sessionRow = (session: SessionSummary, fromResume: boolean) => {
    const key = sessionKey(session);
    const importing = sessionsView.importingKey === key;
    const failed = sessionsView.importErrorKey === key;
    return (
      <li key={key}>
        <button
          type="button"
          className="thread-row"
          {...(fromResume
            ? { "data-session-id": session.native_session_id }
            : { "data-agent-session": session.native_session_id })}
          disabled={importing}
          aria-busy={importing || undefined}
          onClick={() => void resumeSession(session, fromResume)}
        >
          <span className="thread-row__title">
            {session.title || session.native_session_id}
          </span>
          {importing ? (
            <span className="thread-row__busy">
              <BusyLabel>Importing...</BusyLabel>
            </span>
          ) : (
            <span className="thread-row__provider">
              {fromResume
                ? session.provider
                : [session.provider, session.cwd].filter(Boolean).join(", ")}
            </span>
          )}
        </button>
        {failed ? (
          <div
            className="session-error session-error--row"
            role="alert"
            {...(fromResume
              ? { "data-resume-session-error": session.native_session_id }
              : { "data-agent-session-error": session.native_session_id })}
          >
            <span>{transportDetailMessage(sessionsView.importError ?? "")}</span>
            <button
              type="button"
              className="session-error__retry"
              data-action="retry-session-import"
              onClick={() => void resumeSession(session, fromResume)}
            >
              Try again
            </button>
          </div>
        ) : null}
      </li>
    );
  };

  const surfaces = (
    <>
      {rightPanelOpen && workerRun ? (
        <section
          className="workers"
          aria-labelledby="workers-heading"
          data-workers
          data-surface="worker"
        >
          <div className="section-header workers__head">
            <div className="workers__heading">
              <h2 id="workers-heading">Workers</h2>
              <p className="workspace__detail" data-workers-goal>
                {workerRun.goal}
              </p>
            </div>
            <button
              type="button"
              className="icon-button workers__close"
              data-action="close-workers"
              aria-label="Close workers"
              title="Close workers"
              onClick={closeWorkerRun}
            >
              <Cross2Icon aria-hidden width={14} height={14} />
            </button>
          </div>
          {workerPaneTasks(workerRun.tasks).length === 0 ? (
            <p className="workspace__detail">No worker threads for this run.</p>
          ) : (() => {
            const allPanes = workerPaneTasks(workerRun.tasks);
            const openPanes = allPanes.filter(
              (task) => !dismissedWorkerIds.includes(task.id),
            );
            return (
              <>
                {dismissedWorkerIds.length > 0 ? (
                  <div className="workers__strip" data-worker-strip>
                    {allPanes.map((task) => {
                      const open = !dismissedWorkerIds.includes(task.id);
                      return (
                        <button
                          key={task.id}
                          type="button"
                          className="workers__chip"
                          data-worker-chip={task.id}
                          data-worker-open={open ? "true" : "false"}
                          onClick={() =>
                            open
                              ? dismissWorkerPane(task.id)
                              : reopenWorkerPane(task.id)
                          }
                        >
                          <span>{task.title || "Untitled task"}</span>
                          <span className="workers__chip-action">
                            {open ? "Open" : "Reopen"}
                          </span>
                        </button>
                      );
                    })}
                  </div>
                ) : null}
                {openPanes.length === 0 ? (
                  <p className="workspace__detail" data-workers-empty>
                    All worker panes are closed. Choose a worker above to reopen it.
                  </p>
                ) : (
                  <div className="workers__stack" data-worker-stack>
                    {openPanes.map((task) => (
                      <WorkerPane
                        key={task.id}
                        task={task}
                        onDismiss={dismissWorkerPane}
                        onKeptOpen={markWorkerKeptOpen}
                      />
                    ))}
                  </div>
                )}
              </>
            );
          })()}
        </section>
      ) : null}
      {rightPanelOpen && sideView.open && sideThread ? (
        <section
          className="side-thread"
          aria-labelledby="side-thread-heading"
          aria-busy={sideView.busy || undefined}
          data-side-thread
          data-surface="side"
        >
          <div className="section-header">
            <h2 id="side-thread-heading">{sideThread.title || "Side chat"}</h2>
            <button
              type="button"
              className="icon-button"
              data-action="close-side-thread"
              aria-label="Close side chat"
              title="Close side chat"
              onClick={closeSideThread}
            >
              <Cross2Icon aria-hidden width={14} height={14} />
            </button>
          </div>
          {sideView.busy ? (
            <LoadingLine>Loading messages...</LoadingLine>
          ) : sideView.error ? (
            <div className="side-chat__error" role="alert" data-side-error>
              <span>{transportDetailMessage(sideView.error)}</span>
              <button
                type="button"
                className="side-chat__retry"
                data-action="retry-side-thread"
                onClick={() => void openSideThread(sideThread)}
              >
                Try again
              </button>
            </div>
          ) : sideMessages.length === 0 ? (
            <p className="workspace__detail">No messages.</p>
          ) : (
            sideMessages.map((message) => (
              <TranscriptMessage key={message.id} message={message} />
            ))
          )}
        </section>
      ) : null}
      {rightPanelOpen ? (
        <section
          className="terminal-section"
          aria-label="Terminal"
          data-surface="terminal"
        >
          {terminalOpen ? (
            <Suspense fallback={<LoadingLine>Loading terminal...</LoadingLine>}>
              <TerminalPane
                cwd={cwd}
                onClose={() => {
                  void chrome.storage.local.set({ terminalOpen: false });
                  setTerminalOpen(false);
                }}
              />
            </Suspense>
          ) : (
            <>
              <div className="section-header">
                <h2>Terminal</h2>
                <div className="section-header__actions">
                  <button
                    type="button"
                    data-action="start-terminal"
                    onClick={openTerminalPanel}
                  >
                    Open terminal
                  </button>
                </div>
              </div>
              <p className="workspace__detail">
                No terminal is open for this workspace.
              </p>
            </>
          )}
        </section>
      ) : null}
      {rightPanelOpen ? (
      <section className="agents" aria-labelledby="agents-heading" data-agents data-surface="agents">
        <div className="section-header">
          <h2 id="agents-heading">Agents</h2>
          <button
            type="button"
            data-action="refresh-agents"
            onClick={() => void loadSessions()}
            disabled={sessionsView.listBusy}
            aria-busy={sessionsView.listBusy || undefined}
          >
            {sessionsView.listBusy ? <BusyLabel>Scanning...</BusyLabel> : "Refresh"}
          </button>
        </div>
        <label className="agent-search">
          Search sessions
          <input
            name="agentQuery"
            type="search"
            value={agentQuery}
            onChange={(event) => setAgentQuery(event.target.value)}
            placeholder="Title, provider, or path"
          />
        </label>
        <h3>Imported</h3>
        {agentThreads.length === 0 ? (
          <p className="workspace__detail">No imported sessions match.</p>
        ) : (
          <ul className="thread-list" data-agent-threads>
            {agentThreads.map((entry) => (
              <li key={entry.id}>
                <div className="thread-row-wrap">
                  <button
                    type="button"
                    className="thread-row"
                    data-agent-thread={entry.id}
                    onClick={() => openThread(entry)}
                  >
                    <span className="thread-row__title">{entry.title}</span>
                    <span className="thread-row__provider">
                      {[entry.provider, entry.cwd].filter(Boolean).join(", ")}
                    </span>
                  </button>
                  <button
                    type="button"
                    className="thread-pin"
                    data-action="open-side-thread"
                    data-side-thread={entry.id}
                    onClick={() => void openSideThread(entry)}
                  >
                    Side
                  </button>
                </div>
              </li>
            ))}
          </ul>
        )}
        <h3>Local sessions</h3>
        {sessionsView.listBusy ? (
          <LoadingLine>Scanning sessions...</LoadingLine>
        ) : sessionsView.listError ? (
          <div className="session-error" role="alert" data-agent-sessions-error>
            <span>{transportDetailMessage(sessionsView.listError)}</span>
            <button
              type="button"
              className="session-error__retry"
              data-action="retry-agent-sessions"
              onClick={() => void loadSessions()}
            >
              Try again
            </button>
          </div>
        ) : sessionsView.listReady ? (
          agentSessions.length === 0 ? (
            <p className="workspace__detail">No unimported sessions.</p>
          ) : (
            <ul className="thread-list" data-agent-sessions>
              {agentSessions.map((session) => sessionRow(session, false))}
            </ul>
          )
        ) : null}
      </section>
      ) : null}
      <section
        className={`files${filePreview ? " files--preview" : ""}`}
        aria-labelledby="files-heading"
        data-files
        data-surface="files"
      >
        <div className="section-header">
          <h2 id="files-heading">Files</h2>
          <div className="files__actions">
            <button
              type="button"
              className="files__new"
              data-action="file-new"
              title="Create a new file in this project"
              onClick={() => openNewFileForm()}
              disabled={newFile.creating}
            >
              <PlusIcon aria-hidden width={13} height={13} />
              New file
            </button>
            <button
              type="button"
              className="icon-button"
              data-action="toggle-folders"
              aria-label={allFoldersCollapsed ? "Expand all folders" : "Collapse all folders"}
              title={
                fileFilterActive
                  ? "Clear the filter to collapse folders"
                  : allFoldersCollapsed
                    ? "Expand all folders"
                    : "Collapse all folders"
              }
              onClick={() =>
                setCollapsedFolders(allFoldersCollapsed ? [] : fileTree.allDirectories)
              }
              disabled={fileFilterActive || fileTree.allDirectories.length === 0}
            >
              {allFoldersCollapsed ? (
                <DoubleArrowDownIcon aria-hidden width={14} height={14} />
              ) : (
                <DoubleArrowUpIcon aria-hidden width={14} height={14} />
              )}
            </button>
            <button
              type="button"
              className="icon-button"
              data-action="refresh-files"
              aria-label="Refresh files"
              title="Refresh files"
              onClick={() => void loadFiles(true)}
              disabled={filesView.listBusy}
              aria-busy={filesView.listBusy || undefined}
            >
              {filesView.listBusy ? (
                <Spinner />
              ) : (
                <ReloadIcon aria-hidden width={14} height={14} />
              )}
            </button>
          </div>
        </div>
        <div className="files__bar">
          <label className="files__filter">
            <MagnifyingGlassIcon aria-hidden width={13} height={13} />
            <span className="sr-only">Filter files</span>
            <input
              name="fileQuery"
              type="text"
              value={fileQuery}
              placeholder="Filter files"
              autoComplete="off"
              spellCheck={false}
              onChange={(event) => {
                setFileQuery(event.target.value);
                filesPanel.clearSearch();
              }}
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  event.preventDefault();
                  void searchFiles();
                }
              }}
            />
          </label>
          <button
            type="button"
            className="files__search"
            data-action="file-search"
            onClick={() => void searchFiles()}
            disabled={filesView.searchBusy || !fileQuery.trim()}
            aria-busy={filesView.searchBusy || undefined}
            title="Search every project file"
          >
            {filesView.searchBusy ? (
              <BusyLabel>Searching...</BusyLabel>
            ) : (
              "Search"
            )}
          </button>
        </div>
        {filesView.searchError ? (
          <div
            className="session-error files__error"
            role="alert"
            data-files-search-error
          >
            <span>{transportDetailMessage(filesView.searchError)}</span>
            <button
              type="button"
              className="session-error__retry"
              data-action="retry-file-search"
              onClick={() => retryFilesSearch()}
            >
              Try again
            </button>
          </div>
        ) : null}
        {newFile.open ? (
          <form
            className="files__create"
            data-file-create
            onSubmit={(event) => {
              event.preventDefault();
              void createNewFile();
            }}
          >
            <input
              name="newFilePath"
              type="text"
              value={newFile.path}
              placeholder="New file path"
              aria-label="New file path"
              autoComplete="off"
              spellCheck={false}
              disabled={newFile.creating}
              autoFocus
              onChange={(event) => updateNewFilePath(event.target.value)}
            />
            <button
              type="submit"
              className="files__create-submit"
              data-action="file-create-submit"
              disabled={newFile.creating || !newFile.path.trim()}
              aria-busy={newFile.creating || undefined}
            >
              {newFile.creating ? <BusyLabel>Creating...</BusyLabel> : "Create"}
            </button>
            <button
              type="button"
              data-action="file-create-cancel"
              onClick={() => closeNewFileForm()}
              disabled={newFile.creating}
            >
              Cancel
            </button>
            {newFile.error ? (
              <p className="files__create-error" role="alert" data-file-create-error>
                {transportDetailMessage(newFile.error)}
              </p>
            ) : null}
          </form>
        ) : null}
        {filesView.listing || fileTree.rows.length > 0 ? (
          <p className="files__summary" data-files-summary>
            {fileFilterActive
              ? `${fileTree.files.length} of ${filesView.listing?.files.length ?? 0} files`
              : `${filesView.listing?.files.length ?? 0} files`}
            {filesView.listing?.truncated && !filesView.search
              ? `. Showing the first ${filesView.listing.files.length}. Search to find more.`
              : ""}
          </p>
        ) : null}
        {filesView.listError ? (
          <div
            className="session-error files__error"
            role="alert"
            data-files-list-error
          >
            <span>{transportDetailMessage(filesView.listError)}</span>
            <button
              type="button"
              className="session-error__retry"
              data-action="retry-files-list"
              onClick={() => void loadFiles(true)}
            >
              Try again
            </button>
          </div>
        ) : null}
        {fileOpenError ? (
          <div
            className="session-error files__error"
            role="alert"
            data-file-open-error
          >
            <span>{transportDetailMessage(fileOpenError.message)}</span>
            <button
              type="button"
              className="session-error__retry"
              data-action="retry-file-open"
              data-path={fileOpenError.path}
              onClick={() => void openFile(fileOpenError.path)}
            >
              Try again
            </button>
          </div>
        ) : null}
        {filesView.loading && fileTree.rows.length === 0 ? (
          <LoadingLine className="files__state">Loading files...</LoadingLine>
        ) : fileTree.rows.length > 0 ? (
          <ul className="file-tree" role="tree" aria-label="Project files" data-file-results>
            {fileTree.rows.map((row) =>
              row.kind === "dir" ? (
                <li key={`dir:${row.path}`} role="treeitem" aria-expanded={!row.collapsed}>
                  <button
                    type="button"
                    className="file-tree__row file-tree__row--dir"
                    data-action="file-toggle"
                    data-path={row.path}
                    style={{ paddingLeft: `${6 + row.depth * 12}px` }}
                    onClick={() => toggleFolder(row.path)}
                  >
                    <span className="file-tree__chevron" aria-hidden="true">
                      {row.collapsed ? (
                        <ChevronRightIcon width={12} height={12} />
                      ) : (
                        <ChevronDownIcon width={12} height={12} />
                      )}
                    </span>
                    <span className="file-tree__name">{row.name}</span>
                  </button>
                </li>
              ) : (
                <li
                  key={`file:${row.path}`}
                  role="treeitem"
                  aria-selected={filePreview?.path === row.path}
                >
                  <button
                    type="button"
                    className="file-tree__row"
                    data-action="file-open"
                    data-path={row.path}
                    aria-current={filePreview?.path === row.path ? "true" : undefined}
                    aria-busy={fileOpening === row.path ? true : undefined}
                    style={{ paddingLeft: `${6 + row.depth * 12}px` }}
                    onClick={() => void openFile(row.path)}
                  >
                    <span className="file-tree__icon" aria-hidden="true">
                      {fileOpening === row.path ? (
                        <Spinner />
                      ) : (
                        <FileKindIcon path={row.path} />
                      )}
                    </span>
                    <span className="file-tree__name">{row.name}</span>
                  </button>
                </li>
              ),
            )}
          </ul>
        ) : filesView.listError ? null : (
          <p className="files__state" role="status">
            {fileFilterActive ? "No matching files." : "No files in this project."}
          </p>
        )}
        {filePreview ? (
          <FileViewer
            key={filePreview.path}
            preview={filePreview}
            busy={fileOpening !== null}
            editor={fileEditor}
            onClose={closeFilePreview}
            onReload={() => void openFile(filePreview.path)}
            onEdit={startEditingFile}
            onDraftChange={editFileDraft}
            onCancelEdit={cancelEditingFile}
            onSave={() => void saveEditedFile()}
            onPromptDelete={askDeleteFile}
            onCancelDelete={dismissDeleteFile}
            onConfirmDelete={() => void deleteEditedFile()}
          />
        ) : null}
        <details className="files__content-search">
          <summary>Search contents</summary>
          <div className="files__content-row">
            <label className="files__filter">
              <span className="sr-only">Content search</span>
              <input
                name="grepQuery"
                type="text"
                value={grepQuery}
                placeholder="Search file contents"
                autoComplete="off"
                spellCheck={false}
                onChange={(event) => {
                  setGrepQuery(event.target.value);
                  filesPanel.clearFailure("grep");
                }}
                onKeyDown={(event) => {
                  if (event.key === "Enter") {
                    event.preventDefault();
                    void searchGrep();
                  }
                }}
              />
            </label>
            <button
              type="button"
              className="files__search"
              data-action="grep-search"
              onClick={() => void searchGrep()}
              disabled={filesView.grepBusy || !grepQuery.trim()}
              aria-busy={filesView.grepBusy || undefined}
            >
              {filesView.grepBusy ? (
                <BusyLabel>Searching...</BusyLabel>
              ) : (
                "Search"
              )}
            </button>
          </div>
          {filesView.grepError ? (
            <div
              className="session-error files__error"
              role="alert"
              data-files-grep-error
            >
              <span>{transportDetailMessage(filesView.grepError)}</span>
              <button
                type="button"
                className="session-error__retry"
                data-action="retry-grep-search"
                onClick={() => retryFilesGrep()}
              >
                Try again
              </button>
            </div>
          ) : null}
          {filesView.grep && filesView.grep.matches.length > 0 ? (
            <ul className="grant-list" data-grep-results>
              {filesView.grep.matches.map((match) => (
                <li key={`${match.path}:${match.line}`}>
                  <button
                    type="button"
                    data-action="file-open"
                    data-path={match.path}
                    onClick={() => void openFile(match.path)}
                  >
                    <span>
                      {match.path}:{match.line}
                    </span>
                    <span className="tab-origin">{match.text}</span>
                  </button>
                </li>
              ))}
            </ul>
          ) : null}
        </details>
      </section>
      <section className="changes" aria-labelledby="changes-heading" data-changes data-surface="changes">
        <div className="section-header">
          <h2 id="changes-heading">Changes</h2>
          <button
            type="button"
            data-action="refresh-changes"
            onClick={() => void refreshChanges()}
            disabled={changesView.busy}
            aria-busy={changesView.busy || undefined}
          >
            {changesView.busy ? <BusyLabel>Refreshing...</BusyLabel> : "Refresh"}
          </button>
        </div>
        {!gitWorkflowView.ready &&
        (gitWorkflowView.loading || gitWorkflowView.needsLoad) ? (
          <LoadingLine>Checking repository...</LoadingLine>
        ) : null}
        {gitWorkflowView.ready && gitWorkflowStatus ? (
          <div className="git-workflow-bar" data-git-workflow-status>
            {gitWorkflowStatus.branch ? (
              <span className="git-workflow-bar__branch">{gitWorkflowStatus.branch}</span>
            ) : null}
            {gitWorkflowStatus.is_repo ? (
              <span className="git-workflow-bar__meta">
                {gitWorkflowStatus.staged_count +
                  gitWorkflowStatus.unstaged_count +
                  gitWorkflowStatus.untracked_count}{" "}
                changed
              </span>
            ) : null}
            <span
              className="git-workflow-bar__auth"
              data-auth={gitWorkflowStatus.gh_auth.authenticated ? "authenticated" : "unauthenticated"}
              title={gitWorkflowStatus.gh_auth.detail}
            >
              {formatGhAuthSummary(gitWorkflowStatus.gh_auth)}
            </span>
            {gitWorkflowView.busy ? <Spinner label="Refreshing repository status" /> : null}
          </div>
        ) : null}
        <h3>Latest diff</h3>
        {changesView.error ? (
          <p className="workspace__error" role="alert" data-changes-error>
            {transportDetailMessage(changesView.error)}
          </p>
        ) : null}
        {changesView.ready ? (
          latestDiff?.diff ? (
            <>
              <div className="review-bar" data-review-bar>
                <span>
                  Review notes: {reviewNotes.length}
                  {latestDiff.turn ? ` on turn ${latestDiff.turn}` : ""}
                </span>
                <button
                  type="button"
                  data-action="send-review-notes"
                  onClick={() => void sendReviewNotes()}
                  disabled={reviewNotes.length === 0 || reviewSend.busy}
                  aria-busy={reviewSend.busy || undefined}
                >
                  {reviewSend.busy ? (
                    <BusyLabel>Sending...</BusyLabel>
                  ) : (
                    "Send review notes"
                  )}
                </button>
              </div>
              {reviewSend.failure ? (
                <div
                  className="session-error"
                  role="alert"
                  data-review-send-error
                >
                  <span>{transportDetailMessage(reviewSend.failure.message)}</span>
                  <button
                    type="button"
                    className="session-error__retry"
                    data-action="retry-send-review-notes"
                    onClick={retrySendReviewNotes}
                  >
                    Try again
                  </button>
                </div>
              ) : null}
              <DiffView
                diff={latestDiff.diff}
                notes={reviewNotes}
                actions={reviewActions.state}
                onAddNote={(anchor, body) => addReviewNote(anchor, body)}
                onDeleteNote={(id) => void deleteReviewNote(id)}
                onRetryDeleteNote={retryDeleteReviewNote}
              />
              {reviewActions.state.notice ? (
                <p className="workspace__detail" role="status" data-review-notice>
                  {reviewActions.state.notice}
                </p>
              ) : null}
            </>
          ) : (
            <p className="workspace__detail">No diff recorded.</p>
          )
        ) : changesView.loading ? (
          <LoadingLine>Loading changes...</LoadingLine>
        ) : changesView.error ? null : (
          <p className="workspace__detail">No diff recorded.</p>
        )}
        <h3>Checkpoints</h3>
        {changesView.ready ? (
          checkpoints.length === 0 ? (
            <p className="workspace__detail">No checkpoints recorded.</p>
          ) : (
            <ul className="grant-list" data-checkpoints>
              {checkpoints.map((checkpoint) => {
                const checkpointView = checkpointDiffRow(
                  checkpointDiffActions.state,
                  checkpoint.turn,
                );
                return (
                  <li key={checkpoint.turn} className="checkpoint-row">
                    <div className="checkpoint-row__head">
                      <span>Turn {checkpoint.turn}</span>
                      <button
                        type="button"
                        data-action="view-checkpoint"
                        data-turn={checkpoint.turn}
                        onClick={() => void viewCheckpoint(checkpoint.turn)}
                        disabled={checkpointView.busy}
                        aria-busy={checkpointView.busy || undefined}
                      >
                        {checkpointView.busy ? (
                          <BusyLabel>Loading...</BusyLabel>
                        ) : (
                          "View diff"
                        )}
                      </button>
                    </div>
                    {checkpointView.failure ? (
                      <div
                        className="session-error"
                        role="alert"
                        data-checkpoint-diff-error={checkpoint.turn}
                      >
                        <span>{transportDetailMessage(checkpointView.failure.message)}</span>
                        <button
                          type="button"
                          className="session-error__retry"
                          data-action="retry-checkpoint-diff"
                          data-turn={checkpoint.turn}
                          onClick={() => void viewCheckpoint(checkpoint.turn)}
                        >
                          Try again
                        </button>
                      </div>
                    ) : null}
                    {checkpointView.diff ? (
                      <pre data-checkpoint-diff={checkpoint.turn}>
                        {checkpointView.diff.diff || "No changes."}
                      </pre>
                    ) : null}
                  </li>
                );
              })}
            </ul>
          )
        ) : changesView.loading || changesView.error ? null : (
          <p className="workspace__detail">No checkpoints recorded.</p>
        )}
        <details className="commit-box" data-commit-section>
          <summary>
            <ChevronRightIcon aria-hidden width={12} height={12} className="disclosure-chevron" />
            <span>Commit changes</span>
          </summary>
          <div className="commit-box__body">
            <label>
              Commit message
              <input
                type="text"
                name="commitMessage"
                value={commitMessage}
                onChange={(event) => {
                  setCommitMessage(event.target.value);
                  gitActions.edit("commit");
                }}
                placeholder="Describe this commit"
              />
            </label>
            <label>
              Files to include
              <select
                name="commitMode"
                value={commitMode}
                onChange={(event) => {
                  setCommitMode(event.target.value === "staged" ? "staged" : "all");
                  gitActions.edit("commit");
                }}
              >
                <option value="all">Stage all changes</option>
                <option value="staged">Staged changes only</option>
              </select>
            </label>
            {commitView.formOpen ? (
              <div className="commit-box__confirm" data-commit-confirm>
                <p className="workspace__detail">
                  Create a local git commit on the active workspace?
                </p>
                <div className="commit-box__actions">
                  <button
                    type="button"
                    data-action="confirm-git-commit"
                    onClick={() => void runGitCommit()}
                    disabled={!canSubmitCommit(commitMessage, commitView.busy)}
                    aria-busy={commitView.busy || undefined}
                  >
                    {commitView.busy ? (
                      <BusyLabel>Committing...</BusyLabel>
                    ) : (
                      "Confirm commit"
                    )}
                  </button>
                  <button
                    type="button"
                    data-action="cancel-git-commit"
                    onClick={() => gitActions.close("commit")}
                    disabled={commitView.busy}
                  >
                    Cancel
                  </button>
                </div>
              </div>
            ) : (
              <div className="commit-box__actions">
                <button
                  type="button"
                  data-action="review-git-commit"
                  onClick={() => gitActions.open("commit")}
                  disabled={!canSubmitCommit(commitMessage, commitView.busy)}
                >
                  Commit changes
                </button>
              </div>
            )}
            {commitNotice ? (
              <p className="workspace__detail" role="status" data-commit-result>
                {commitNotice}
              </p>
            ) : null}
            {commitView.failure ? (
              <div className="session-error" role="alert" data-commit-error>
                <span>{transportDetailMessage(commitView.failure.message)}</span>
                <button
                  type="button"
                  className="session-error__retry"
                  data-action="retry-git-commit"
                  onClick={() => retryGitAction("commit")}
                >
                  Try again
                </button>
              </div>
            ) : null}
          </div>
        </details>
        <details className="commit-box" data-push-pr-section>
          <summary>
            <ChevronRightIcon aria-hidden width={12} height={12} className="disclosure-chevron" />
            <span>Push and Pull Request</span>
          </summary>
          <div className="commit-box__body">
            <label>
              Remote target
              <select
                name="pushRemote"
                value={pushRemote}
                onChange={(event) => {
                  setPushRemote(event.target.value);
                  gitActions.edit("push");
                }}
              >
                {gitWorkflowStatus && gitWorkflowStatus.push_targets.length > 0 ? (
                  gitWorkflowStatus.push_targets.map((target) => (
                    <option key={target.remote} value={target.remote}>
                      {formatPushTargetLabel(target)}
                    </option>
                  ))
                ) : (
                  <option value="origin">origin</option>
                )}
              </select>
            </label>
            {pushView.formOpen ? (
              <div className="commit-box__confirm" data-push-confirm>
                <p className="workspace__detail">
                  Push the current branch to {pushRemote || "origin"}?
                </p>
                <div className="commit-box__actions">
                  <button
                    type="button"
                    data-action="confirm-git-push"
                    onClick={() => void runGitPush()}
                    disabled={pushView.busy}
                    aria-busy={pushView.busy || undefined}
                  >
                    {pushView.busy ? <BusyLabel>Pushing...</BusyLabel> : "Confirm push"}
                  </button>
                  <button
                    type="button"
                    data-action="cancel-git-push"
                    onClick={() => gitActions.close("push")}
                    disabled={pushView.busy}
                  >
                    Cancel
                  </button>
                </div>
              </div>
            ) : (
              <div className="commit-box__actions">
                <button
                  type="button"
                  data-action="review-git-push"
                  onClick={() => gitActions.open("push")}
                  disabled={pushView.busy}
                >
                  Push branch
                </button>
              </div>
            )}
            {pushNotice ? (
              <p className="workspace__detail" role="status" data-push-result>
                {pushNotice}
              </p>
            ) : null}
            {pushView.failure ? (
              <div className="session-error" role="alert" data-push-error>
                <span>{transportDetailMessage(pushView.failure.message)}</span>
                <button
                  type="button"
                  className="session-error__retry"
                  data-action="retry-git-push"
                  onClick={() => retryGitAction("push")}
                >
                  Try again
                </button>
              </div>
            ) : null}
            <hr className="commit-box__divider" />
            <label>
              Pull request title (optional)
              <input
                type="text"
                name="prTitle"
                value={prTitle}
                onChange={(event) => {
                  setPrTitle(event.target.value);
                  gitActions.edit("pr-create");
                }}
                placeholder="Defaults to latest commit subject"
              />
            </label>
            {prCreateView.formOpen ? (
              <div className="commit-box__confirm" data-pr-create-confirm>
                <p className="workspace__detail">
                  Open a pull request from the current branch on{" "}
                  {gitWorkflowStatus?.forge === "gitlab" ? "GitLab" : "GitHub"}?
                </p>
                <div className="commit-box__actions">
                  <button
                    type="button"
                    data-action="confirm-git-pr"
                    onClick={() => void runGitPrCreate()}
                    disabled={prCreateView.busy}
                    aria-busy={prCreateView.busy || undefined}
                  >
                    {prCreateView.busy ? (
                      <BusyLabel>Creating...</BusyLabel>
                    ) : (
                      "Confirm create PR"
                    )}
                  </button>
                  <button
                    type="button"
                    data-action="cancel-git-pr"
                    onClick={() => gitActions.close("pr-create")}
                    disabled={prCreateView.busy}
                  >
                    Cancel
                  </button>
                </div>
              </div>
            ) : (
              <div className="commit-box__actions">
                <button
                  type="button"
                  data-action="review-git-pr"
                  onClick={() => gitActions.open("pr-create")}
                  disabled={prCreateView.busy}
                >
                  Create PR
                </button>
              </div>
            )}
            {prCreateResult ? (
              <p className="workspace__detail" role="status" data-pr-create-result>
                Created{" "}
                <a href={prCreateResult.url} target="_blank" rel="noreferrer">
                  {prCreateResult.number ? `#${prCreateResult.number}` : prCreateResult.url}
                </a>{" "}
                ({prCreateResult.title})
              </p>
            ) : null}
            {prCreateView.failure ? (
              <div className="session-error" role="alert" data-pr-create-error>
                <span>{transportDetailMessage(prCreateView.failure.message)}</span>
                <button
                  type="button"
                  className="session-error__retry"
                  data-action="retry-git-pr"
                  onClick={() => retryGitAction("pr-create")}
                >
                  Try again
                </button>
              </div>
            ) : null}
          </div>
        </details>
      </section>
      <section
        className="checks"
        aria-labelledby="checks-heading"
        data-checks
        data-surface="checks"
      >
        <div className="section-header">
          <h2 id="checks-heading">Checks</h2>
          <button
            type="button"
            data-action="refresh-checks"
            onClick={() => void refreshChecks()}
            disabled={checksView.busy}
            aria-busy={checksView.busy || undefined}
          >
            {checksView.busy ? <BusyLabel>Refreshing...</BusyLabel> : "Refresh"}
          </button>
        </div>
        {checksView.error ? (
          <p className="workspace__error" role="alert" data-checks-error>
            {transportDetailMessage(checksView.error)}
          </p>
        ) : null}
        {checksView.ready && checksReport?.pr ? (
          <div className="checks__pr" data-checks-pr>
            <div className="checks__pr-head">
              <span className="checks__pr-number">#{checksReport.pr.number}</span>
              <span className="checks__pr-title">{checksReport.pr.title}</span>
              {checksReport.pr.url ? (
                <a
                  href={checksReport.pr.url}
                  target="_blank"
                  rel="noreferrer"
                  className="checks__link"
                >
                  Open
                  <ExternalLinkIcon aria-hidden width={12} height={12} />
                </a>
              ) : null}
            </div>
            <p className="workspace__detail">
              {[
                checksReport.pr.head_ref,
                checksReport.pr.draft ? "Draft" : null,
                checksReport.pr.state,
              ]
                .filter(Boolean)
                .join(", ")}
            </p>
          </div>
        ) : null}
        {checksView.ready ? (
          checksReport && checksReport.checks.length > 0 ? (() => {
            const summary = summarizeChecks(checksReport.checks);
            return (
              <>
                <div className="checks__summary" data-checks-summary>
                  <span data-check-count="total">
                    {summary.total} {summary.total === 1 ? "check" : "checks"}
                  </span>
                  {summary.passed > 0 ? (
                    <span data-check-count="passed">{summary.passed} passing</span>
                  ) : null}
                  {summary.failed > 0 ? (
                    <span data-check-count="failed">{summary.failed} failing</span>
                  ) : null}
                  {summary.cancelled > 0 ? (
                    <span data-check-count="cancelled">{summary.cancelled} cancelled</span>
                  ) : null}
                  {summary.actionRequired > 0 ? (
                    <span data-check-count="action-required">
                      {summary.actionRequired} action required
                    </span>
                  ) : null}
                  {summary.pending > 0 ? (
                    <span data-check-count="pending">{summary.pending} pending</span>
                  ) : null}
                  {summary.neutral > 0 ? (
                    <span data-check-count="neutral">{summary.neutral} unresolved</span>
                  ) : null}
                </div>
                <ul className="checks__list" data-check-rows>
                  {checksReport.checks.map((check) => {
                    const tone = checkStatusTone(check);
                    return (
                      <li
                        key={`${check.name}-${check.state}`}
                        className="checks__row"
                        data-check-status={tone}
                      >
                        <span className="checks__name">
                          {check.link ? (
                            <a href={check.link} target="_blank" rel="noreferrer">
                              {check.name}
                            </a>
                          ) : (
                            check.name
                          )}
                        </span>
                        <span className={`checks__pill checks__pill--${tone}`}>
                          {checkStatusLabel(check)}
                        </span>
                      </li>
                    );
                  })}
                </ul>
              </>
            );
          })() : checksReport?.error ? (
            <p className="workspace__detail" data-checks-empty>
              {checksReport.error}
            </p>
          ) : (
            <p className="workspace__detail" data-checks-empty>
              No checks recorded for this branch.
            </p>
          )
        ) : checksView.loading || checksView.needsLoad ? (
          <LoadingLine>Checking pull request status...</LoadingLine>
        ) : checksView.error ? null : (
          <p className="workspace__detail" data-checks-empty>
            No checks recorded for this branch.
          </p>
        )}
        {checksView.ready && checksReport?.pr ? (
          <div className="checks__actions">
            <details className="commit-box" data-pr-review-section>
              <summary>
                <ChevronRightIcon aria-hidden width={12} height={12} className="disclosure-chevron" />
                <span>Review pull request</span>
              </summary>
              <div className="commit-box__body">
                <label>
                  Decision
                  <select
                    name="prReviewAction"
                    value={prReviewAction}
                    onChange={(event) => {
                      const next = event.target.value;
                      setPrReviewAction(
                        next === "comment" || next === "request-changes"
                          ? next
                          : "approve",
                      );
                      gitActions.edit("pr-review");
                    }}
                  >
                    <option value="approve">Approve</option>
                    <option value="comment">Comment</option>
                    <option value="request-changes">Request changes</option>
                  </select>
                </label>
                <label>
                  Review note{prReviewAction === "approve" ? " (optional)" : ""}
                  <textarea
                    name="prReviewBody"
                    rows={2}
                    value={prReviewBody}
                    onChange={(event) => {
                      setPrReviewBody(event.target.value);
                      gitActions.edit("pr-review");
                    }}
                    placeholder={
                      prReviewAction === "approve"
                        ? "Optional approval comment"
                        : "Explain the review feedback"
                    }
                  />
                </label>
                {prReviewView.formOpen ? (
                  <div className="commit-box__confirm" data-pr-review-confirm>
                    <p className="workspace__detail">
                      Submit {prReviewAction} review on #{checksReport.pr.number}?
                    </p>
                    <div className="commit-box__actions">
                      <button
                        type="button"
                        data-action="confirm-git-pr-review"
                        onClick={() => void runGitPrReview()}
                        disabled={!canSubmitPrReview(prReviewAction, prReviewBody, prReviewView.busy)}
                        aria-busy={prReviewView.busy || undefined}
                      >
                        {prReviewView.busy ? (
                          <BusyLabel>Submitting...</BusyLabel>
                        ) : (
                          "Confirm review"
                        )}
                      </button>
                      <button
                        type="button"
                        data-action="cancel-git-pr-review"
                        onClick={() => gitActions.close("pr-review")}
                        disabled={prReviewView.busy}
                      >
                        Cancel
                      </button>
                    </div>
                  </div>
                ) : (
                  <div className="commit-box__actions">
                    <button
                      type="button"
                      data-action="review-git-pr-review"
                      onClick={() => gitActions.open("pr-review")}
                      disabled={!canSubmitPrReview(prReviewAction, prReviewBody, prReviewView.busy)}
                    >
                      Review PR
                    </button>
                  </div>
                )}
                {prReviewNotice ? (
                  <p className="workspace__detail" role="status" data-pr-review-result>
                    {prReviewNotice}
                  </p>
                ) : null}
                {prReviewView.failure ? (
                  <div className="session-error" role="alert" data-pr-review-error>
                    <span>{transportDetailMessage(prReviewView.failure.message)}</span>
                    <button
                      type="button"
                      className="session-error__retry"
                      data-action="retry-git-pr-review"
                      onClick={() => retryGitAction("pr-review")}
                    >
                      Try again
                    </button>
                  </div>
                ) : null}
              </div>
            </details>
            <details className="commit-box" data-pr-merge-section>
              <summary>
                <ChevronRightIcon aria-hidden width={12} height={12} className="disclosure-chevron" />
                <span>Merge pull request</span>
              </summary>
              <div className="commit-box__body">
                <label>
                  Merge method
                  <select
                    name="prMergeMethod"
                    value={prMergeMethod}
                    onChange={(event) => {
                      const next = event.target.value;
                      setPrMergeMethod(
                        next === "merge" || next === "rebase" ? next : "squash",
                      );
                      gitActions.edit("pr-merge");
                    }}
                  >
                    <option value="squash">Squash and merge</option>
                    <option value="merge">Create a merge commit</option>
                    <option value="rebase">Rebase and merge</option>
                  </select>
                </label>
                {prMergeView.formOpen ? (
                  <div className="commit-box__confirm" data-pr-merge-confirm>
                    <p className="workspace__detail">
                      Merge #{checksReport.pr.number} with {prMergeMethod}?
                    </p>
                    <div className="commit-box__actions">
                      <button
                        type="button"
                        data-action="confirm-git-pr-merge"
                        onClick={() => void runGitPrMerge()}
                        disabled={!canMergePr(checksReport.pr, prMergeView.busy)}
                        aria-busy={prMergeView.busy || undefined}
                      >
                        {prMergeView.busy ? (
                          <BusyLabel>Merging...</BusyLabel>
                        ) : (
                          "Confirm merge"
                        )}
                      </button>
                      <button
                        type="button"
                        data-action="cancel-git-pr-merge"
                        onClick={() => gitActions.close("pr-merge")}
                        disabled={prMergeView.busy}
                      >
                        Cancel
                      </button>
                    </div>
                  </div>
                ) : (
                  <div className="commit-box__actions">
                    <button
                      type="button"
                      data-action="review-git-pr-merge"
                      onClick={() => gitActions.open("pr-merge")}
                      disabled={!canMergePr(checksReport.pr, prMergeView.busy)}
                    >
                      Merge PR
                    </button>
                  </div>
                )}
                {prMergeNotice ? (
                  <p className="workspace__detail" role="status" data-pr-merge-result>
                    {prMergeNotice}
                  </p>
                ) : null}
                {prMergeView.failure ? (
                  <div className="session-error" role="alert" data-pr-merge-error>
                    <span>{transportDetailMessage(prMergeView.failure.message)}</span>
                    <button
                      type="button"
                      className="session-error__retry"
                      data-action="retry-git-pr-merge"
                      onClick={() => retryGitAction("pr-merge")}
                    >
                      Try again
                    </button>
                  </div>
                ) : null}
              </div>
            </details>
          </div>
        ) : null}
      </section>
      <section className="worktrees" aria-labelledby="worktrees-heading" data-worktrees data-surface="worktrees">
        <div className="section-header">
          <h2 id="worktrees-heading">Worktrees</h2>
          <button
            type="button"
            data-action="refresh-worktrees"
            onClick={() => void refreshWorktrees()}
            disabled={worktreesView.busy}
            aria-busy={worktreesView.busy || undefined}
          >
            {worktreesView.busy ? <BusyLabel>Refreshing...</BusyLabel> : "Refresh"}
          </button>
        </div>
        {worktreesView.error ? (
          <p className="workspace__error" role="alert" data-worktrees-error>
            {transportDetailMessage(worktreesView.error)}
          </p>
        ) : null}
        {worktreesView.ready ? (
          worktrees.length === 0 ? (
            <p className="workspace__detail">No worktrees found.</p>
          ) : (
            <ul className="grant-list" data-worktree-rows>
              {worktrees.map((worktree) => (
                <li key={worktree.path}>
                  <span>{worktree.path}</span>
                  <span className="tab-origin">
                    {[worktree.branch, worktree.detached ? "detached" : null]
                      .filter(Boolean)
                      .join(", ")}
                  </span>
                </li>
              ))}
            </ul>
          )
        ) : worktreesView.loading ? (
          <LoadingLine>Loading worktrees...</LoadingLine>
        ) : worktreesView.error ? null : (
          <p className="workspace__detail">No worktrees found.</p>
        )}
      </section>
      <section className="usage" aria-labelledby="usage-heading" data-usage data-surface="usage">
        <div className="section-header">
          <h2 id="usage-heading">Usage</h2>
          <button
            type="button"
            data-action="refresh-usage"
            onClick={() => void refreshUsage()}
            disabled={usageView.busy}
            aria-busy={usageView.busy || undefined}
          >
            {usageView.busy ? <BusyLabel>Refreshing...</BusyLabel> : "Refresh"}
          </button>
        </div>
        {usageView.error ? (
          <p className="workspace__error" role="alert" data-usage-error>
            {transportDetailMessage(usageView.error)}
          </p>
        ) : null}
        {usageView.ready ? (
          !usage || usage.rows.length === 0 ? (
            <p className="workspace__detail">No usage recorded.</p>
          ) : (
            <ul className="grant-list" data-usage-rows>
              <li>
                <span>Input tokens</span>
                <span>{usage.totals.input_tokens}</span>
              </li>
              <li>
                <span>Output tokens</span>
                <span>{usage.totals.output_tokens}</span>
              </li>
              <li>
                <span>Cache read</span>
                <span>{usage.totals.cache_read_tokens}</span>
              </li>
              <li>
                <span>Cache creation</span>
                <span>{usage.totals.cache_creation_tokens}</span>
              </li>
              <li>
                <span>Cost (USD)</span>
                <span>{usage.totals.cost_usd.toFixed(4)}</span>
              </li>
              {usage.rows.map((row) => (
                <li key={`${row.turn}:${row.created_at}`}>
                  <span>Turn {row.turn}</span>
                  <span className="tab-origin">
                    {[row.provider, row.model, `${row.input_tokens} in`, `${row.output_tokens} out`]
                      .filter(Boolean)
                      .join(", ")}
                  </span>
                </li>
              ))}
            </ul>
          )
        ) : usageView.loading ? (
          <LoadingLine>Loading usage...</LoadingLine>
        ) : usageView.error ? null : (
          <p className="workspace__detail">No usage recorded.</p>
        )}
      </section>
      <section className="activity" aria-labelledby="activity-heading" data-activity data-surface="activity">
        <div className="section-header">
          <h2 id="activity-heading">Activity</h2>
          <button
            type="button"
            data-action="refresh-activity"
            onClick={() => void refreshActivity()}
            disabled={activityView.busy}
            aria-busy={activityView.busy || undefined}
          >
            {activityView.busy ? <BusyLabel>Refreshing...</BusyLabel> : "Refresh"}
          </button>
        </div>
        {activityView.error ? (
          <p className="workspace__error" role="alert" data-activity-error>
            {transportDetailMessage(activityView.error)}
          </p>
        ) : null}
        {activityView.loading &&
        !activityView.ready &&
        subagents.length === 0 &&
        runs.length === 0 &&
        auditEvents.length === 0 ? (
          <LoadingLine>Loading activity...</LoadingLine>
        ) : (
          <>
        <h3>Subagents</h3>
        {subagents.length === 0 ? (
          <p className="workspace__detail">No subagents recorded.</p>
        ) : (
          <ul className="grant-list" data-subagents>
            {subagents.map((subagent) => (
              <li key={subagentKey(subagent)}>
                <button
                  type="button"
                  className="thread-row"
                  data-action="open-subagent"
                  onClick={() => setSelectedSubagent(subagent)}
                >
                  <span>{subagent.name}</span>
                  <span className="tab-origin">
                    {[subagent.status, subagent.provider, subagent.thread_title]
                      .filter(Boolean)
                      .join(", ")}
                  </span>
                </button>
              </li>
            ))}
          </ul>
        )}
        <h3>Orchestration</h3>
        {runs.length === 0 ? (
          <p className="workspace__detail">No orchestration runs.</p>
        ) : (
          <ul className="grant-list" data-orchestration>
            {runs.map((run) => (
              <li key={run.id}>
                <button
                  type="button"
                  className="thread-row"
                  data-action="toggle-run"
                  data-run-id={run.id}
                  aria-expanded={expandedRun === run.id}
                  onClick={() =>
                    setExpandedRun((current) => (current === run.id ? null : run.id))
                  }
                >
                  <span>{run.goal}</span>
                  <span className="tab-origin">
                    {[run.status, `${run.tasks.length} task(s)`].join(", ")}
                  </span>
                </button>
                {expandedRun === run.id ? (
                  <ul className="grant-list" data-run-tasks>
                    {run.tasks.map((task) => (
                      <li key={task.id}>
                        {task.thread_id ? (
                          <button
                            type="button"
                            className="thread-row"
                            data-action="open-worker"
                            data-worker-task={task.id}
                            onClick={() => openWorkerRun(run.id)}
                          >
                            <span>{task.title}</span>
                            <span className="tab-origin">
                              {[task.status, task.provider, task.branch]
                                .filter(Boolean)
                                .join(", ")}
                            </span>
                          </button>
                        ) : (
                          <>
                            <span>{task.title}</span>
                            <span className="tab-origin">
                              {[task.status, task.provider, task.branch]
                                .filter(Boolean)
                                .join(", ")}
                            </span>
                          </>
                        )}
                      </li>
                    ))}
                  </ul>
                ) : null}
              </li>
            ))}
          </ul>
        )}
        <h3>Audit</h3>
        {auditEvents.length === 0 ? (
          <p className="workspace__detail">No audit events.</p>
        ) : (
          <ul className="grant-list" data-audit>
            {auditEvents.map((event) => (
              <li key={event.id}>
                <span>{event.action}</span>
                <span className="tab-origin">
                  {[event.scope, event.actor, event.created_at].join(", ")}
                </span>
              </li>
            ))}
          </ul>
        )}
          </>
        )}
      </section>
    </>
  );

  const railDestinations: {
    id: string;
    label: string;
    icon: ReactNode;
    onClick: () => void;
  }[] = [
    {
      id: "threads",
      label: "Threads",
      icon: <ChatBubbleIcon aria-hidden width={16} height={16} />,
      onClick: openThreads,
    },
    {
      id: "activity",
      label: "Activity",
      icon: <ActivityLogIcon aria-hidden width={16} height={16} />,
      onClick: () => revealWorkspace("activity", "activity-heading"),
    },
    {
      id: "changes",
      label: "Changes",
      icon: <CodeIcon aria-hidden width={16} height={16} />,
      onClick: () => revealWorkspace("changes", "changes-heading"),
    },
    {
      id: "files",
      label: "Files",
      icon: <FileIcon aria-hidden width={16} height={16} />,
      onClick: () => revealWorkspace("files", "files-heading"),
    },
    {
      id: "skills",
      label: "Skills and MCP",
      icon: <CubeIcon aria-hidden width={16} height={16} />,
      onClick: () => revealWorkspace("skills", "skills-mcp-heading"),
    },
    {
      id: "automations",
      label: "Automations",
      icon: <ClockIcon aria-hidden width={16} height={16} />,
      onClick: () => revealWorkspace("automations", "automations-heading"),
    },
    {
      id: "tasks",
      label: "Tasks",
      icon: <CheckboxIcon aria-hidden width={16} height={16} />,
      onClick: () => revealWorkspace("tasks", "tasks-heading"),
    },
    {
      id: "usage",
      label: "Usage",
      icon: <ReaderIcon aria-hidden width={16} height={16} />,
      onClick: () => revealWorkspace("usage", "usage-heading"),
    },
    {
      id: "browser",
      label: "Browser",
      icon: <GlobeIcon aria-hidden width={16} height={16} />,
      onClick: () => revealWorkspace("browser", "tabs-heading"),
    },
    {
      id: "openbrowser",
      label: "OpenBrowser",
      icon: <RocketIcon aria-hidden width={16} height={16} />,
      onClick: () => revealWorkspace("openbrowser", "openbrowser-heading"),
    },
  ];

  const workingDuration = turnRunning
    ? workingForLabel(turnStartedAt, turnClock)
    : null;
  const transcriptThreadId = thread?.id ?? "";
  const inlineSubagentRuns = useMemo(
    () =>
      transcriptThreadId
        ? turnSubagentRuns(subagents, transcriptThreadId)
        : [],
    [subagents, transcriptThreadId],
  );
  const transcriptItems = useMemo(
    () =>
      groupToolMessages(
        findQuery
          ? messages
              .filter((message) =>
                message.text.toLowerCase().includes(findQuery.toLowerCase()),
              )
              .map((message) => ({ kind: "message" as const, message }))
          : mergeTranscriptRuns(messages, inlineSubagentRuns),
      ),
    [findQuery, inlineSubagentRuns, messages],
  );

  const newTabView = tabActionView(tabActions.state, "new-tab");
  const readActiveView = tabActionView(tabActions.state, "read-active");
  const readTabsView = tabActionView(tabActions.state, "read-tabs");
  const openUrlView = tabActionView(tabActions.state, "open-url");
  const searchWebView = tabActionView(tabActions.state, "search-web");
  const undoView = tabActionView(tabActions.state, "undo");
  const enableSessionsView = tabActionView(tabActions.state, "enable-sessions");
  const closeOriginView = tabActionView(tabActions.state, "close-origin");
  const closeSelectedView = tabActionView(tabActions.state, "close-selected");
  const enableGroupsView = tabActionView(tabActions.state, "enable-groups");
  const groupSelectedView = tabActionView(tabActions.state, "group-selected");
  const tabSections = useMemo(
    () => tabListSections(tabs, tabGroups, tabQuery, tabGroupsAvailable),
    [tabs, tabGroups, tabQuery, tabGroupsAvailable],
  );
  const visibleTabIds = tabSections.flatMap((section) =>
    section.kind === "group" && section.collapsed
      ? []
      : section.tabs.map((tab) => tab.id),
  );

  /// One tab row, shared by the grouped and ungrouped sections. Every row
  /// keeps its own `tab:<id>` spinner, failure, and exact-payload retry.
  function renderTabRow(tab: TabInfo) {
              const origin = originOf(tab.url);
              const granted = origin !== null && grants.includes(origin);
              const rowKey = tabRowKey(tab.id);
              const rowView = tabActionView(tabActions.state, rowKey);
              const rowBusy = rowView.busy;
              const renameBusy =
                rowBusy &&
                (rowView.action === "rename" || rowView.action === "grant-rename");
              const navigateBusy = rowBusy && rowView.action === "navigate";
              const readBusy =
                rowBusy && (rowView.action === "read" || rowView.action === "allow-read");
              const closeBusy = rowBusy && rowView.action === "close";
              const focusBusy = rowBusy && rowView.action === "focus";
              const groupChoices = groupChoicesForTabs(tabGroups, [tab]);
              const otherWindows = tabWindows.filter((window) => window.id !== tab.windowId);
              return (
                <li
                  key={tab.id}
                  className="tab-row"
                  data-tab-id={tab.id}
                  aria-busy={rowBusy || undefined}
                >
                  <input
                    type="checkbox"
                    className="tab-row__select"
                    data-action="select-tab"
                    aria-label={`Select ${tab.title || "tab"}`}
                    checked={selectedTabs.includes(tab.id)}
                    onChange={() => toggleTabSelected(tab.id)}
                  />
                  {pendingRename?.id === tab.id ? (
                    <div className="tab-edit">
                      <input
                        name="renameTab"
                        type="text"
                        aria-label="Tab name"
                        value={pendingRename.value}
                        onChange={(event) => {
                          setPendingRename({ id: tab.id, value: event.target.value });
                          tabActions.clearFailure(rowKey);
                        }}
                        onKeyDown={(event) => {
                          if (event.key === "Enter") {
                            event.preventDefault();
                            void confirmRename(tab);
                          } else if (event.key === "Escape") {
                            setPendingRename(null);
                          }
                        }}
                      />
                      <button
                        type="button"
                        data-action="confirm-rename"
                        onClick={() => void confirmRename(tab)}
                        disabled={renameBusy}
                        aria-busy={renameBusy || undefined}
                      >
                        {renameBusy ? <BusyLabel>Saving...</BusyLabel> : "Save"}
                      </button>
                      {origin && !granted ? (
                        <button
                          type="button"
                          data-action="grant-rename-tab"
                          onClick={() => void grantAndRename(tab)}
                          disabled={renameBusy}
                          aria-busy={renameBusy || undefined}
                        >
                          {renameBusy ? (
                            <BusyLabel>Allowing...</BusyLabel>
                          ) : (
                            "Allow and rename"
                          )}
                        </button>
                      ) : null}
                      <button
                        type="button"
                        data-action="cancel-rename"
                        onClick={() => setPendingRename(null)}
                        disabled={renameBusy}
                      >
                        Cancel
                      </button>
                    </div>
                  ) : pendingNavigate?.id === tab.id ? (
                    <div className="tab-edit">
                      <input
                        name="navigateTab"
                        type="text"
                        aria-label="Tab URL"
                        value={pendingNavigate.value}
                        onChange={(event) => {
                          setPendingNavigate({ id: tab.id, value: event.target.value });
                          tabActions.clearFailure(rowKey);
                        }}
                        onKeyDown={(event) => {
                          if (event.key === "Enter") {
                            event.preventDefault();
                            void confirmNavigate(tab);
                          } else if (event.key === "Escape") {
                            setPendingNavigate(null);
                          }
                        }}
                      />
                      <button
                        type="button"
                        data-action="confirm-navigate"
                        onClick={() => void confirmNavigate(tab)}
                        disabled={navigateBusy}
                        aria-busy={navigateBusy || undefined}
                      >
                        {navigateBusy ? <BusyLabel>Opening...</BusyLabel> : "Go"}
                      </button>
                      <button
                        type="button"
                        data-action="cancel-navigate"
                        onClick={() => setPendingNavigate(null)}
                        disabled={navigateBusy}
                      >
                        Cancel
                      </button>
                    </div>
                  ) : (
                    <>
                      <button
                        type="button"
                        className="tab-title"
                        data-action="focus-tab"
                        title="Switch to this tab"
                        onClick={() => void runRowAction(tab, "focus")}
                        disabled={rowBusy}
                        aria-busy={focusBusy || undefined}
                      >
                        {focusBusy ? (
                          <Spinner />
                        ) : (
                          <GlobeIcon aria-hidden width={13} height={13} />
                        )}
                        <span>{tab.title || "Untitled"}</span>
                      </button>
                      <span className="tab-origin">{origin ?? "Unsupported page"}</span>
                      {origin ? (
                        granted ? (
                          <button
                            type="button"
                            data-action="read-tab"
                            onClick={() => void readGranted(tab)}
                            disabled={rowBusy}
                            aria-busy={readBusy || undefined}
                          >
                            {readBusy ? <BusyLabel>Reading...</BusyLabel> : "Read page"}
                          </button>
                        ) : (
                          <button
                            type="button"
                            data-action="grant-read-tab"
                            onClick={() => void allowAndRead(tab)}
                            disabled={rowBusy}
                            aria-busy={readBusy || undefined}
                          >
                            {readBusy ? (
                              <BusyLabel>Reading...</BusyLabel>
                            ) : (
                              "Allow and read"
                            )}
                          </button>
                        )
                      ) : null}
                      {pendingClose === tab.id ? (
                        <>
                          <button
                            type="button"
                            data-action="confirm-close"
                            onClick={() => void confirmClose(tab)}
                            disabled={closeBusy}
                            aria-busy={closeBusy || undefined}
                          >
                            {closeBusy ? <BusyLabel>Closing...</BusyLabel> : "Confirm close"}
                          </button>
                          <button
                            type="button"
                            data-action="cancel-close"
                            onClick={() => setPendingClose(null)}
                            disabled={closeBusy}
                          >
                            Cancel
                          </button>
                        </>
                      ) : (
                        <button
                          type="button"
                          data-action="close-tab"
                          onClick={() => setPendingClose(tab.id)}
                        >
                          Close
                        </button>
                      )}
                      {rowBusy ? <Spinner label="Working on tab" /> : null}
                      <select
                        data-action="tab-more"
                        aria-label={`Actions for ${tab.title || "tab"}`}
                        defaultValue=""
                        disabled={rowBusy}
                        onChange={(event) => {
                          const action = event.target.value;
                          event.target.value = "";
                          void runRowAction(tab, action);
                        }}
                      >
                        <option value="" disabled>
                          More
                        </option>
                        <option value="focus">Switch to tab</option>
                        <option value="navigate">Change URL</option>
                        <option value="rename">Rename</option>
                        <option value="pin">{tab.pinned ? "Unpin" : "Pin"}</option>
                        <option value="mute">{tab.muted ? "Unmute" : "Mute"}</option>
                        <option value="reload">Reload</option>
                        <option value="duplicate">Duplicate</option>
                        <option value="copy-url">Copy URL</option>
                        <option value="move">Move to new window</option>
                        {otherWindows.map((window) => (
                          <option key={window.id} value={`window:${window.id}`}>
                            Move to window {windowNumber(tabWindows, window.id)}
                          </option>
                        ))}
                        {!tab.discarded ? (
                          <option value="discard">Discard</option>
                        ) : null}
                        {groupChoices.map((group) => (
                          <option key={group.id} value={`group:${group.id}`}>
                            Move to {tabGroupTitle(group)}
                          </option>
                        ))}
                        {tabGroupsAvailable ? (
                          <option value="new-group">New group</option>
                        ) : null}
                        {tab.groupId >= 0 ? (
                          <option value="ungroup-tab">Ungroup</option>
                        ) : null}
                        {origin && tab.groupId === -1 ? (
                          <option value="group">Group with same origin</option>
                        ) : null}
                        {origin ? (
                          <option value="close-origin">Close all from this origin</option>
                        ) : null}
                      </select>
                    </>
                  )}
                  <TabActionError
                    actionKey={rowKey}
                    message={rowView.error}
                    onRetry={() => retryTabActionKey(rowKey)}
                  />
                </li>
              );
  }

  return (
    <div
      className="workspace-shell"
      data-surface={surface.phase}
      data-minimal-shell={minimalShell ? "true" : "false"}
      data-choose-project={chooseProjectView ? "true" : "false"}
      data-boot-pending={hostBootPending ? "true" : "false"}
      data-first-run={firstRunLanding && tourStep === null ? "true" : "false"}
      data-helper={helperVisible ? "true" : "false"}
      data-openbrowser-state={openBrowserState}
      data-rail-auto-hide={railAutoHide ? "true" : "false"}
      data-section={workspaceSection}
      data-panel={shellPanelOpen ? "open" : "closed"}
      style={{ "--right-panel-width": `${rightPanelWidth}px` } as CSSProperties}
    >
      {!minimalShell ? (
        <nav
          className="app-rail"
          aria-label="Workspace sections"
          data-auto-hide={railAutoHide ? "true" : "false"}
        >
          <div className="app-rail__inner">
            {railDestinations.map((item) =>
              railHidden.includes(item.id) ? null : (
                <button
                  key={item.id}
                  type="button"
                  data-rail={item.id}
                  aria-current={workspaceSection === item.id ? "page" : undefined}
                  aria-label={item.label}
                  title={item.label}
                  onClick={item.onClick}
                >
                  {item.icon}
                  <span className="rail-label">{item.label}</span>
                </button>
              ),
            )}
            <div className="app-rail__customize" ref={railCustomizeRef}>
              <button
                type="button"
                data-action="rail-customize"
                aria-haspopup="dialog"
                aria-expanded={railMenuOpen}
                aria-label="Customize rail"
                title="Customize rail"
                onClick={() => setRailMenuOpen((open) => !open)}
              >
                <DotsHorizontalIcon aria-hidden width={16} height={16} />
                <span className="rail-label">Customize rail</span>
              </button>
              {railMenuOpen
                ? createPortal(
                    <div
                      ref={railMenuRef}
                      className="rail-menu"
                      role="dialog"
                      aria-label="Customize rail"
                      data-rail-menu
                      style={
                        railMenuPosition
                          ? { left: railMenuPosition.left, top: railMenuPosition.top }
                          : undefined
                      }
                    >
                      <p className="rail-menu__title">Show on the rail</p>
                      <ul className="rail-menu__list">
                        {railDestinations
                          .filter((item) => isOptionalRailId(item.id))
                          .map((item) => (
                            <li key={item.id}>
                              <label>
                                <input
                                  type="checkbox"
                                  name="railVisible"
                                  value={item.id}
                                  checked={!railHidden.includes(item.id)}
                                  onChange={() => toggleRailItem(item.id)}
                                />
                                <span>{item.label}</span>
                              </label>
                            </li>
                          ))}
                      </ul>
                      <div className="rail-menu__divider" aria-hidden="true" />
                      <label className="rail-menu__toggle">
                        <input
                          type="checkbox"
                          name="railAutoHide"
                          checked={railAutoHide}
                          onChange={() => setRailAutoHidePreference(!railAutoHide)}
                        />
                        <span>Auto-hide rail</span>
                      </label>
                    </div>,
                    document.body,
                  )
                : null}
            </div>
            <button
              type="button"
              data-rail="settings"
              aria-current={workspaceSection === "settings" ? "page" : undefined}
              aria-label="Settings"
              title="Settings"
              onClick={() => revealWorkspace("settings", "settings-heading")}
            >
              <GearIcon aria-hidden width={16} height={16} />
              <span className="rail-label">Settings</span>
            </button>
          </div>
        </nav>
      ) : null}
      <aside
        id="thread-sidebar"
        className="sidebar"
        aria-label="Threads"
        hidden={!sidebarOpen || minimalShell}
        style={{ width: sidebarWidth }}
      >
        <div className="sidebar__scroll">
        <div className="sidebar__header">
          <div className="sidebar__brand">
            <span className="brand-mark" aria-hidden="true">
              B
            </span>
            <span>Baton</span>
          </div>
          <span
            className={
              bridge.kind === "connecting"
                ? "environment-pill loading-line"
                : "environment-pill"
            }
            data-environment={bridge.kind}
            title={status}
            aria-busy={bridge.kind === "connecting" || undefined}
          >
            {bridge.kind === "connecting" ? (
              <Spinner />
            ) : (
              <span className="environment-dot" aria-hidden="true" />
            )}
            {environmentLabel}
          </span>
          <div className="sidebar__history" aria-label="History">
            <button
              type="button"
              data-action="history-back"
              aria-label="Back"
              title="Back"
              onClick={() => window.history.back()}
            >
              <ChevronLeftIcon aria-hidden width={14} height={14} />
              <span className="sr-only">Back</span>
            </button>
            <button
              type="button"
              data-action="history-forward"
              aria-label="Forward"
              title="Forward"
              onClick={() => window.history.forward()}
            >
              <ChevronRightIcon aria-hidden width={14} height={14} />
              <span className="sr-only">Forward</span>
            </button>
          </div>
          <button
            type="button"
            className="sidebar__collapse"
            data-action="collapse-sidebar"
            aria-label="Collapse sidebar"
            title="Collapse sidebar (Ctrl+B)"
            onClick={toggleSidebar}
          >
            <ChevronLeftIcon aria-hidden width={14} height={14} />
          </button>
        </div>
        <div className="sidebar__subheader">
          <h2 className="sr-only">Threads</h2>
          <div className="sidebar__actions">
            <button
              type="button"
              data-action="resume-session"
              aria-label="Resume local session"
              title="Resume local session"
              onClick={() => resumeLocalSession()}
            >
              <ReaderIcon aria-hidden width={14} height={14} />
              <span className="sidebar__action-label">Resume</span>
            </button>
            <button
              type="button"
              data-action="new-thread"
              aria-label="New thread"
              title="New thread"
              onClick={startNewThread}
            >
              <PlusIcon aria-hidden width={14} height={14} />
              <span className="sidebar__action-label">New thread</span>
            </button>
          </div>
        </div>
        {sessionsView.resumeOpen ? (
          <section className="resume-panel" aria-label="Resume local session">
            <h3>Resume local session</h3>
            {sessionsView.listBusy ? (
              <LoadingLine className="sidebar__empty">Loading sessions...</LoadingLine>
            ) : sessionsView.listError ? (
              <div className="session-error" role="alert" data-resume-sessions-error>
                <span>{transportDetailMessage(sessionsView.listError)}</span>
                <button
                  type="button"
                  className="session-error__retry"
                  data-action="retry-resume-sessions"
                  onClick={() => void loadSessions()}
                >
                  Try again
                </button>
              </div>
            ) : sessionsView.listReady ? (
              sessions.length === 0 ? (
                <p className="sidebar__empty">No unimported sessions.</p>
              ) : (
                <ul className="thread-list">
                  {sessions.map((session) => sessionRow(session, true))}
                </ul>
              )
            ) : null}
            <button
              type="button"
              data-action="close-resume"
              onClick={() => sessionLoad.closeResume()}
            >
              Close
            </button>
          </section>
        ) : null}
        <label className="sidebar__search">
          <MagnifyingGlassIcon aria-hidden width={15} height={15} />
          <input
            ref={searchRef}
            type="search"
            placeholder="Search threads"
            aria-label="Search threads"
            value={threadQuery}
            onChange={(event) => setThreadQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "ArrowDown") {
                event.preventDefault();
                focusThreadAt(0);
              } else if (event.key === "Escape") {
                setThreadQuery("");
              }
            }}
          />
        </label>
        {Object.keys(drafts).length > 0 ? (
          <section className="drafts" aria-label="Drafts" data-drafts>
            <h3>Drafts</h3>
            <ul className="thread-list">
              {Object.entries(drafts).map(([threadId, text]) => (
                <li key={threadId} data-draft-id={threadId}>
                  <button
                    type="button"
                    className="thread-row"
                    onClick={() => openDraft(threadId)}
                  >
                    <span className="thread-row__title">
                      {threads.find((entry) => entry.id === threadId)?.title ??
                        (isUnsentDraftKey(threadId) ? "Unsent message" : "New thread")}
                    </span>
                    <span className="thread-row__provider">{text.slice(0, 60)}</span>
                  </button>
                  <button
                    type="button"
                    data-action="discard-draft"
                    onClick={() => discardDraft(threadId)}
                  >
                    Discard
                  </button>
                </li>
              ))}
            </ul>
          </section>
        ) : null}
        {threadsView.error ? (
          <p className="sidebar__error">{transportDetailMessage(threadsView.error)}</p>
        ) : null}
        {!threadsView.loaded ? <SidebarSkeleton /> : null}
        {threadsView.loaded && visibleThreads.length === 0 ? (
          <p className="sidebar__empty">
            {threadQuery.trim() ? "No threads match." : "No threads yet."}
          </p>
        ) : null}
        {pinned.length > 0 ? (
          <section data-thread-section="pinned">
            <h3>
              <span>Pinned</span>
              <span>{pinned.length}</span>
            </h3>
            <ul className="thread-list">
              {pinned.map((entry, index) =>
                renderThreadRow(entry, visibleIndex.get(entry.id) ?? index),
              )}
            </ul>
          </section>
        ) : null}
        {projectGroups.length > 0 ? (
          <section className="sidebar-projects" aria-label="Projects" data-sidebar-projects>
            {projectGroups.map((group) => {
              const collapsed = collapsedProjects.includes(group.cwd);
              return (
                <section
                  key={group.cwd}
                  className="sidebar-project"
                  data-project-group={group.cwd}
                >
                  <h3 className="sidebar-project__heading">
                    <button
                      type="button"
                      className="sidebar-project__toggle"
                      data-action="toggle-project-group"
                      data-project-group={group.cwd}
                      aria-expanded={!collapsed}
                      title={group.label}
                      onClick={() => toggleProjectGroup(group.cwd)}
                    >
                      <span className="project-mark" aria-hidden="true">
                        {projectInitials(group.label)}
                      </span>
                      <span className="sidebar-project__label">{group.label}</span>
                      <span className="sidebar-project__count">
                        {group.threads.length}
                      </span>
                      <ChevronRightIcon
                        aria-hidden
                        width={12}
                        height={12}
                        className="sidebar-project__chevron"
                      />
                    </button>
                    <button
                      type="button"
                      className="sidebar-project__hide"
                      data-action="hide-project"
                      data-project-group={group.cwd}
                      aria-label={`Hide ${group.label} from sidebar`}
                      title="Hide from sidebar"
                      onClick={() => hideProjectFromSidebar(group.cwd)}
                    >
                      <EyeNoneIcon aria-hidden width={12} height={12} />
                    </button>
                  </h3>
                  {collapsed ? null : (
                    <ul className="thread-list">
                      {group.threads.map((entry, index) =>
                        renderThreadRow(
                          entry,
                          visibleIndex.get(entry.id) ?? index,
                          false,
                        ),
                      )}
                    </ul>
                  )}
                </section>
              );
            })}
          </section>
        ) : null}
        {hiddenProjectViews.length > 0 ? (
          <HiddenProjectsSection
            projects={hiddenProjectViews}
            onShow={showProjectInSidebar}
          />
        ) : null}
        {settledOpen && archivedThreads.length > 0 ? (
          <section
            className="sidebar__settled-list"
            aria-label="Settled threads"
            data-settled-section
          >
            <ul className="thread-list">
              {archivedThreads.map((entry, index) =>
                renderThreadRow(entry, orderedThreads.length + index),
              )}
            </ul>
          </section>
        ) : null}
        </div>
        <button
          type="button"
          className="sidebar__settled-toggle"
          data-action="toggle-settled"
          aria-expanded={settledOpen}
          onClick={() => setSettledOpen((open) => !open)}
        >
          <span className="sidebar__settled-label">Settled</span>
          <span className="sidebar__settled-count" data-settled-count>
            {archivedThreads.length}
          </span>
          <ChevronRightIcon
            aria-hidden
            width={13}
            height={13}
            className="sidebar__settled-chevron"
          />
        </button>
        <div
          className="sidebar__resize"
          role="separator"
          aria-label="Resize sidebar"
          aria-orientation="vertical"
          aria-valuemin={220}
          aria-valuemax={480}
          aria-valuenow={sidebarWidth}
          tabIndex={0}
          onPointerDown={beginResize}
          onKeyDown={resizeWithKey}
        />
        <div className="sidebar__footer">
          <button
            type="button"
            data-action="footer-settings"
            aria-current={workspaceSection === "settings" ? "page" : undefined}
            aria-label="Settings"
            title="Settings"
            onClick={() => revealWorkspace("settings", "settings-heading")}
          >
            <GearIcon aria-hidden width={15} height={15} />
            <span className="sr-only">Settings</span>
          </button>
          {!railHidden.includes("tasks") ? (
            <button
              type="button"
              data-action="footer-tasks"
              aria-current={workspaceSection === "tasks" ? "page" : undefined}
              aria-label="Tasks"
              title="Tasks (Alt+K)"
              onClick={() => revealWorkspace("tasks", "tasks-heading")}
            >
              <CheckboxIcon aria-hidden width={15} height={15} />
              <span className="sr-only">Tasks</span>
            </button>
          ) : null}
          {!railHidden.includes("changes") ? (
            <button
              type="button"
              data-action="footer-changes"
              aria-current={workspaceSection === "changes" ? "page" : undefined}
              aria-label="Changes"
              title="Changes (Alt+C)"
              onClick={() => revealWorkspace("changes", "changes-heading")}
            >
              <CodeIcon aria-hidden width={15} height={15} />
              <span className="sr-only">Changes</span>
            </button>
          ) : null}
          {!railHidden.includes("usage") ? (
            <button
              type="button"
              data-action="footer-usage"
              aria-current={workspaceSection === "usage" ? "page" : undefined}
              aria-label="Usage"
              title="Usage (Alt+U)"
              onClick={() => revealWorkspace("usage", "usage-heading")}
            >
              <BarChartIcon aria-hidden width={15} height={15} />
              <span className="sr-only">Usage</span>
            </button>
          ) : null}
          {!railHidden.includes("activity") ? (
            <button
              type="button"
              data-action="footer-activity"
              aria-current={workspaceSection === "activity" ? "page" : undefined}
              aria-label="Activity"
              title="Activity (Alt+A)"
              onClick={() => revealWorkspace("activity", "activity-heading")}
            >
              <ActivityLogIcon aria-hidden width={15} height={15} />
              <span className="sr-only">Activity</span>
            </button>
          ) : null}
        </div>
      </aside>
      <main className="workspace">
        <header className="workspace__header">
          {!minimalShell ? (
            <button
              type="button"
              className="workspace__toggle"
              data-action="toggle-sidebar"
              aria-expanded={sidebarOpen}
              aria-controls="thread-sidebar"
              aria-label="Toggle sidebar"
              title="Toggle sidebar (Ctrl+B)"
              onClick={toggleSidebar}
            >
              <HamburgerMenuIcon aria-hidden width={16} height={16} />
              <span className="sr-only">Threads</span>
            </button>
          ) : null}
          {minimalShell ? (
            <>
              <div className="workspace__onboarding-brand">
                <span className="brand-mark" aria-hidden="true">
                  B
                </span>
                <h1 title="Baton">Baton</h1>
                {firstRunLanding ? (
                  <span
                    className="workspace__project-name"
                    title={activeCwd || "Workspace"}
                  >
                    {projectLabel}
                  </span>
                ) : null}
              </div>
              {firstRunLanding ? (
                <button
                  type="button"
                  className="workspace__change-project"
                  data-action="change-project"
                  onClick={reopenProjectChooser}
                >
                  Change project
                </button>
              ) : null}
            </>
          ) : (
            <div className="workspace__crumbs">
              <span className="project-mark" aria-hidden="true">
                {projectMark}
              </span>
              <span
                className="workspace__project-name"
                title={activeCwd || "Workspace"}
              >
                {projectLabel}
              </span>
              <span className="workspace__crumb-sep" aria-hidden="true">
                /
              </span>
              <h1 title={workspaceTitle}>{workspaceTitle}</h1>
            </div>
          )}
          {!minimalShell ? (
            <div className="workspace__actions">
              <span className="workspace__version sr-only">v{version}</span>
              <button
                type="button"
                data-action="open-terminal"
                aria-expanded={rightPanelOpen && rightPanelTab === "terminal"}
                aria-label="Open terminal"
                title="Open terminal (Alt+T)"
                onClick={openTerminalPanel}
              >
                <CodeIcon aria-hidden width={16} height={16} />
                <span className="sr-only">Terminal</span>
              </button>
              <button
                type="button"
                data-action="toggle-right-panel"
                aria-expanded={rightPanelOpen}
                aria-label="Toggle right panel"
                title="Toggle right panel"
                onClick={toggleRightPanel}
              >
                <ColumnsIcon aria-hidden width={16} height={16} />
                <span className="sr-only">Panel</span>
              </button>
              <button
                type="button"
                data-action="pop-out"
                aria-label="Open in new window"
                title="Open in new window"
                onClick={popOut}
              >
                <ExternalLinkIcon aria-hidden width={16} height={16} />
                <span className="sr-only">Pop out</span>
              </button>
            </div>
          ) : null}
        </header>
      {hostBootPending ? (
        <BootSurface />
      ) : helperVisible ? (
        <HelperSetup
          detail={bridge.kind === "unavailable" ? bridge.detail : ""}
          checking={helperChecking}
          onRetry={retryHelperHost}
        />
      ) : chooseProjectView ? (
        <section
          className="project-chooser"
          aria-labelledby="choose-project-heading"
          data-chooser-locked={chooserLocked ? "true" : "false"}
          data-chooser-action={chooserActions.state.phase}
          data-chooser-action-kind={chooserActions.state.action ?? ""}
        >
          <header className="project-chooser__intro">
            <h2 id="choose-project-heading">Choose a project</h2>
          </header>
          <form
            className="project-chooser__form"
            onSubmit={(event) => {
              event.preventDefault();
              void chooseProject();
            }}
          >
            <div className="project-chooser__row">
              <label className="project-chooser__field">
                <span className="sr-only">Project folder</span>
                <input
                  name="projectPath"
                  type="text"
                  value={projectInput}
                  placeholder="Type a folder path or name"
                  autoComplete="off"
                  spellCheck={false}
                  autoFocus
                  disabled={chooserLocked || chooserAction.busy}
                  onChange={(event) => {
                    chooserActions.clearError();
                    setProjectInput(event.target.value);
                  }}
                />
              </label>
              <button
                type="button"
                className="project-chooser__pick"
                data-action="pick-project-folder"
                onClick={() => void pickProjectFolder()}
                disabled={chooserAction.busy || chooserLocked}
                aria-busy={chooserAction.running === "pick" || undefined}
              >
                {chooserAction.running === "pick" ? (
                  <BusyLabel>Waiting for folder...</BusyLabel>
                ) : (
                  "Select folder"
                )}
              </button>
            </div>
            <div className="project-chooser__status">
              <p
                className={
                  projectChoiceState.state === "checking"
                    ? "project-chooser__preview loading-line"
                    : "project-chooser__preview"
                }
                data-project-preview
                data-state={projectChoiceState.state}
                role="status"
                aria-busy={projectChoiceState.state === "checking" || undefined}
              >
                {projectChoiceState.state === "checking" ? <Spinner /> : null}
                {projectChoiceState.message}
              </p>
              {chooserLocked ? (
                <button
                  type="button"
                  className="project-chooser__retry"
                  data-action="retry-chooser"
                  onClick={() => void retryChooserHost()}
                  disabled={chooserRetrying}
                  aria-busy={chooserRetrying || undefined}
                >
                  {chooserRetrying ? (
                    <BusyLabel>Checking...</BusyLabel>
                  ) : (
                    "Try again"
                  )}
                </button>
              ) : null}
            </div>
            <div className="project-chooser__actions">
              <button
                type="button"
                className="project-chooser__scratch"
                data-action="start-without-folder"
                onClick={() => void startWithoutFolder()}
                disabled={chooserAction.busy || chooserLocked}
                aria-busy={chooserAction.running === "scratch" || undefined}
              >
                {chooserAction.running === "scratch" ? (
                  <BusyLabel>Preparing...</BusyLabel>
                ) : (
                  "Start without a folder"
                )}
              </button>
              <button
                type="submit"
                className="project-chooser__submit"
                data-action="choose-project"
                disabled={
                  !projectChoiceState.canSubmit ||
                  chooserAction.busy ||
                  chooserLocked
                }
                aria-busy={chooserAction.running === "open" || undefined}
              >
                {chooserAction.running === "open" ? (
                  <BusyLabel>Opening...</BusyLabel>
                ) : (
                  projectChoiceState.actionLabel
                )}
              </button>
            </div>
          </form>
          {projectListLoading && projectList.length === 0 ? (
            <LoadingLine className="project-chooser__recent">
              Loading projects...
            </LoadingLine>
          ) : projectList.length > 0 ? (
            <div className="project-chooser__recent">
              <ul>
                {projectList.map((project) => (
                  <li key={project.root}>
                    <button
                      type="button"
                      data-action="pick-recent-project"
                      data-project-root={project.root}
                      onClick={() => {
                        chooserActions.clearError();
                        if (project.root === projectInput) return;
                        setProjectPreviewError(null);
                        setProjectInput(project.root);
                      }}
                      disabled={chooserLocked || chooserAction.busy}
                    >
                      <span className="project-chooser__recent-name">{project.name}</span>
                      <span className="project-chooser__recent-path">
                        {projectParentPath(project.root)}
                      </span>
                    </button>
                  </li>
                ))}
              </ul>
            </div>
          ) : null}
        </section>
      ) : firstRunLanding ? (
        <section
          className="onboarding-landing"
          data-onboarding-landing
          aria-label="Get started"
        >
          {harnesses.length > 0 ? (
            <ProviderSetup
              harnesses={providerSetupHarnesses}
              profiles={profileCatalog}
              projectName={projectLabel}
              onConnected={handleProviderConnected}
              onStartChatting={startFirstThread}
              onDemo={firstRunReady ? runOrchestrationDemo : undefined}
              onTour={startTour}
              onDismiss={dismissProviderOnboarding}
            />
          ) : error ? null : (
            <ProviderSetupSkeleton />
          )}
        </section>
      ) : null}
      {!hostBootPending ? (
      <section className="workspace__status" aria-live="polite" data-state={bridge.kind}>
        <p
          className={bridge.kind === "connecting" ? "loading-line" : undefined}
          aria-busy={bridge.kind === "connecting" || undefined}
        >
          {bridge.kind === "connecting" ? <Spinner /> : null}
          {status}
        </p>
        {bridge.kind === "unavailable" && !helperVisible && !chooseProjectView ? (
          <div className="workspace__status-recovery">
            <p className="workspace__detail">{transportDetailMessage(bridge.detail)}</p>
            <button
              type="button"
              className="workspace__reconnect"
              data-action="reconnect-host"
              disabled={reconnecting}
              onClick={() => void reconnectHost()}
              aria-busy={reconnecting || undefined}
            >
              {reconnecting ? <BusyLabel>Reconnecting...</BusyLabel> : "Reconnect"}
            </button>
            <details className="workspace__status-details" data-recovery-details>
              <summary>Technical details</summary>
              <code>{bridge.detail}</code>
            </details>
          </div>
        ) : null}
      </section>
      ) : null}
      {!minimalShell && !firstRunLanding && workspaceSection === "threads" && localImport && hasLocalImport ? (
        <details className="local-import" data-local-details>
          <summary>
            <ChevronRightIcon aria-hidden width={12} height={12} className="disclosure-chevron" />
            <span className="local-import__summary-row">
              <span>Local import</span>
              <span className="local-import__summary" data-local-import>
                {localImportSummary}
                {localImport.diagnostics.length > 0
                  ? `, ${countLabel(localImport.diagnostics.length, "file issue")}`
                  : ""}
              </span>
            </span>
          </summary>
          {localImport.threads.length > 0 ? (
            <section aria-labelledby="local-sessions-heading">
              <h3 id="local-sessions-heading">
                Imported sessions ({localImport.threads.length})
              </h3>
              <ul className="grant-list">
                {localImport.threads.map((imported) => (
                  <li key={imported.id}>
                    <span className="tab-title">{imported.title}</span>
                    <span className="tab-origin">{imported.provider}</span>
                    <button
                      type="button"
                      data-imported-thread={imported.id}
                      onClick={() => void openImportedThread(imported.id)}
                      disabled={transcriptView.pendingId === imported.id}
                      aria-busy={transcriptView.pendingId === imported.id || undefined}
                    >
                      {transcriptView.pendingId === imported.id ? (
                        <BusyLabel>Opening...</BusyLabel>
                      ) : (
                        "Open"
                      )}
                    </button>
                  </li>
                ))}
              </ul>
            </section>
          ) : null}
          {localImport.skills.length > 0 ? (
            <section aria-labelledby="local-skills-heading">
              <h3 id="local-skills-heading">
                Skills ({localImport.skills.length})
              </h3>
              <ul className="grant-list">
                {localImport.skills.map((skill) => (
                  <li key={`${skill.source}:${skill.path}`}>
                    <span>{skill.name}</span>
                    <span className="tab-origin">{skill.source}</span>
                  </li>
                ))}
              </ul>
            </section>
          ) : null}
          {configuredHarnessCount > 0 ? (
            <section aria-labelledby="local-settings-heading">
              <h3 id="local-settings-heading">
                Harness settings ({configuredHarnessCount})
              </h3>
              <ul className="grant-list">
                {localImport.settings
                  .filter((settings) => settings.configured)
                  .map((settings) => (
                    <li key={settings.provider}>
                      <span>{settings.provider}</span>
                      <span className="tab-origin">
                        {[settings.model, settings.permission_mode]
                          .filter(Boolean)
                          .join(", ") || "Default"}
                      </span>
                    </li>
                  ))}
              </ul>
            </section>
          ) : null}
          {localImport.mcp_servers.length > 0 ? (
            <section aria-labelledby="local-mcp-heading">
              <h3 id="local-mcp-heading">
                MCP servers ({localImport.mcp_servers.length})
              </h3>
              <ul className="grant-list">
                {localImport.mcp_servers.map((name) => (
                  <li key={name}>
                    <span>{name}</span>
                  </li>
                ))}
              </ul>
            </section>
          ) : null}
          {localImport.diagnostics.length > 0 ? (
            <section aria-labelledby="local-diagnostics-heading" data-local-diagnostics>
              <h3 id="local-diagnostics-heading">
                File issues ({localImport.diagnostics.length})
              </h3>
              <ul className="grant-list">
                {localImport.diagnostics.map((diagnostic) => (
                  <li
                    key={`${diagnostic.source}:${diagnostic.path}:${diagnostic.error}`}
                    data-diagnostic-source={diagnostic.source}
                  >
                    <span>{diagnostic.source}</span>
                    <span className="tab-origin">{diagnostic.error}</span>
                    <span className="workspace__detail">{diagnostic.path}</span>
                  </li>
                ))}
              </ul>
            </section>
          ) : null}
        </details>
      ) : null}
      {globalErrorBanner(error) && !helperVisible ? (
        <p className="workspace__error" role="alert" data-global-error>
          {globalErrorBanner(error)}
        </p>
      ) : null}
      {!minimalShell && !firstRunLanding ? (
        <div className="thread-inspector" data-thread-inspector>
          {workspaceSection === "threads" ? (
            <aside
              className="context-card"
              data-context-card
              aria-label="Project context"
            >
              <div className="context-card__head">
                <span className="project-mark" aria-hidden="true">
                  {projectMark}
                </span>
                <div className="context-card__identity">
                  <strong title={projectLabel}>{projectLabel}</strong>
                  <span>{providerLabel}</span>
                </div>
                <button
                  type="button"
                  className="icon-button"
                  data-action="context-settings"
                  aria-label="Project settings"
                  title="Project settings"
                  onClick={() => revealWorkspace("settings", "settings-heading")}
                >
                  <GearIcon aria-hidden width={15} height={15} />
                </button>
              </div>
              <div className="context-card__rows">
                <button
                  type="button"
                  className="context-card__row"
                  data-action="context-files"
                  onClick={() => openRightPanel("files")}
                >
                  <FileIcon aria-hidden width={14} height={14} />
                  <span className="context-card__row-label">Files</span>
                  <ChevronRightIcon aria-hidden width={12} height={12} />
                </button>
                <button
                  type="button"
                  className="context-card__row"
                  data-action="context-terminal"
                  onClick={openTerminalPanel}
                >
                  <InputIcon aria-hidden width={14} height={14} />
                  <span className="context-card__row-label">Terminal</span>
                  <kbd>Alt+T</kbd>
                </button>
                <button
                  type="button"
                  className="context-card__row"
                  data-action="context-diff"
                  onClick={() => openRightPanel("changes")}
                >
                  <CodeIcon aria-hidden width={14} height={14} />
                  <span className="context-card__row-label">Changes</span>
                  {changeStats.files > 0 ? (
                    <span className="context-card__diff">
                      <span className="diff-add">+{changeStats.additions}</span>
                      <span className="diff-del">-{changeStats.deletions}</span>
                    </span>
                  ) : null}
                  <ChevronRightIcon aria-hidden width={12} height={12} />
                </button>
              </div>
              <dl className="context-card__facts">
                <div>
                  <dt>Workspace</dt>
                  <dd title={activeCwd || "No workspace selected"}>
                    {activeCwd || "No workspace selected"}
                  </dd>
                </div>
                <div>
                  <dt>Branch</dt>
                  <dd>{branchLabel || "Default branch"}</dd>
                </div>
                <div>
                  <dt>Model</dt>
                  <dd>{model || thread?.model || "Harness default"}</dd>
                </div>
              </dl>
            </aside>
          ) : null}
          {approvals.length > 0 ? (
            <section
              className="interactions interaction-card"
              aria-labelledby="approvals-heading"
              data-approvals
              aria-busy={
                interactionSectionBusy(interactionAnswer.state, "approval") || undefined
              }
            >
              <h2
                id="approvals-heading"
                className={
                  interactionSectionBusy(interactionAnswer.state, "approval")
                    ? "loading-line"
                    : undefined
                }
              >
                {interactionSectionBusy(interactionAnswer.state, "approval") ? (
                  <Spinner />
                ) : null}
                Approval needed
              </h2>
              {approvals.map((approval) => {
                const key = interactionAnswerKeyFor("approval", approval.request_id);
                const view = interactionAnswerView(interactionAnswer.state, key);
                return (
                  <article
                    key={approval.request_id}
                    data-approval-id={approval.request_id}
                    aria-busy={view.busy || undefined}
                  >
                    <h3>{approval.kind}</h3>
                    <p>{approval.summary}</p>
                    <div className="section-header__actions">
                      {approval.choices.map((choice) => {
                        const answering =
                          view.pending?.kind === "approval" &&
                          view.pending.choice === choice.id;
                        return (
                          <button
                            key={choice.id}
                            type="button"
                            data-action="approval-choice"
                            data-choice={choice.id}
                            disabled={view.busy}
                            aria-busy={answering || undefined}
                            onClick={() => respondApproval(approval, choice.id)}
                          >
                            {answering ? (
                              <BusyLabel>Answering...</BusyLabel>
                            ) : (
                              choice.label
                            )}
                          </button>
                        );
                      })}
                    </div>
                    {view.error ? (
                      <div
                        className="session-error"
                        role="alert"
                        data-interaction-error={key}
                      >
                        <span>{transportDetailMessage(view.error)}</span>
                        <button
                          type="button"
                          className="session-error__retry"
                          data-action="retry-interaction-answer"
                          onMouseDown={(event) => event.preventDefault()}
                          onClick={() =>
                            retryInteractionAnswer("approval", approval.request_id)
                          }
                        >
                          Try again
                        </button>
                      </div>
                    ) : null}
                  </article>
                );
              })}
            </section>
          ) : null}
          {questions.length > 0 ? (
            <section
              className="interactions interaction-card"
              aria-labelledby="questions-heading"
              data-questions
              aria-busy={
                interactionSectionBusy(interactionAnswer.state, "question") || undefined
              }
            >
              <h2
                id="questions-heading"
                className={
                  interactionSectionBusy(interactionAnswer.state, "question")
                    ? "loading-line"
                    : undefined
                }
              >
                {interactionSectionBusy(interactionAnswer.state, "question") ? (
                  <Spinner />
                ) : null}
                Question
              </h2>
              {questions.map((question) => {
                const key = interactionAnswerKeyFor("question", question.request_id);
                const view = interactionAnswerView(interactionAnswer.state, key);
                return (
                  <article
                    key={question.request_id}
                    data-question-id={question.request_id}
                    aria-busy={view.busy || undefined}
                  >
                    {question.questions.map((prompt) => {
                      const promptDraft = answers[question.request_id]?.[prompt.id];
                      const selectionLimit =
                        prompt.multi_select &&
                        typeof prompt.max_selections === "number"
                          ? prompt.max_selections
                          : null;
                      const atSelectionLimit =
                        selectionLimit !== null &&
                        questionDraftSelectionCount(prompt, promptDraft) >= selectionLimit;
                      return (
                        <fieldset key={prompt.id}>
                          <legend>{prompt.header}</legend>
                          <p>{prompt.question}</p>
                          {selectionLimit !== null ? (
                            <p className="interaction-hint" data-question-cap={selectionLimit}>
                              Choose up to {selectionLimit} option
                              {selectionLimit === 1 ? "" : "s"}.
                            </p>
                          ) : null}
                          <div className="section-header__actions">
                            {prompt.options.map((option) => {
                              const selected = (promptDraft?.selected ?? []).includes(option.id);
                              return (
                                <button
                                  key={option.id}
                                  type="button"
                                  data-action="question-option"
                                  data-prompt={prompt.id}
                                  data-option={option.id}
                                  disabled={view.busy || (atSelectionLimit && !selected)}
                                  aria-pressed={selected}
                                  onClick={() =>
                                    updateQuestionDraft(question.request_id, prompt.id, (draft) =>
                                      pickQuestionOption(prompt, draft, option.id),
                                    )
                                  }
                                >
                                  {option.label}
                                </button>
                              );
                            })}
                          </div>
                          {prompt.allow_custom ? (
                            <label>
                              Custom answer
                              <input
                                type={prompt.secret ? "password" : "text"}
                                data-action="question-custom"
                                data-prompt={prompt.id}
                                disabled={view.busy}
                                value={promptDraft?.custom ?? ""}
                                onChange={(event) => {
                                  const text = event.target.value;
                                  updateQuestionDraft(question.request_id, prompt.id, (draft) =>
                                    editQuestionCustom(prompt, draft, text),
                                  );
                                }}
                              />
                            </label>
                          ) : null}
                        </fieldset>
                      );
                    })}
                    <button
                      type="button"
                      data-action="answer-question"
                      disabled={
                        view.busy ||
                        !questionDraftReady(question, answers[question.request_id] ?? {})
                      }
                      onClick={() => submitAnswers(question)}
                      aria-busy={view.busy || undefined}
                    >
                      {view.busy ? (
                        <BusyLabel>Submitting...</BusyLabel>
                      ) : (
                        "Submit answers"
                      )}
                    </button>
                    {view.error ? (
                      <div
                        className="session-error"
                        role="alert"
                        data-interaction-error={key}
                      >
                        <span>{transportDetailMessage(view.error)}</span>
                        <button
                          type="button"
                          className="session-error__retry"
                          data-action="retry-interaction-answer"
                          onMouseDown={(event) => event.preventDefault()}
                          onClick={() =>
                            retryInteractionAnswer("question", question.request_id)
                          }
                        >
                          Try again
                        </button>
                      </div>
                    ) : null}
                  </article>
                );
              })}
            </section>
          ) : null}
        </div>
      ) : null}
      {!chooseProjectView && workspaceSection === "skills" ? (
      <section className="skills-mcp" aria-labelledby="skills-mcp-heading" data-skills-mcp>
        <div className="section-header">
          <h2 id="skills-mcp-heading">Skills &amp; MCP</h2>
          <div className="section-header__actions">
            <button
              type="button"
              data-action="skills-openbrowser"
              onClick={() => revealWorkspace("openbrowser", "openbrowser-heading")}
            >
              OpenBrowser
            </button>
            <button
              type="button"
              data-action="refresh-skills-mcp"
              title="Runs the same idempotent local import used at startup. New sessions and configs are discovered, and secrets never leave the host."
              onClick={() => void refreshLocalImport()}
              disabled={localImportView.busy}
              aria-busy={localImportView.busy || undefined}
            >
              {localImportView.busy ? <BusyLabel>Scanning...</BusyLabel> : "Rescan"}
            </button>
          </div>
        </div>
        <p className="workspace__detail">
          Discovered from local Claude Code, Codex, Cursor, Grok, Antigravity,
          OpenCode, and shared skill homes. Requesting a rescan runs the same
          idempotent local import used at startup and never returns secret
          values.
        </p>
        {localImportView.error ? (
          <div
            className="session-error skills-mcp__error"
            role="alert"
            data-local-import-error
          >
            <span>{transportDetailMessage(localImportView.error)}</span>
            {localImportView.retryCwd !== null ? (
              <button
                type="button"
                className="session-error__retry"
                data-action="retry-local-import"
                onClick={retryLocalImport}
              >
                Try again
              </button>
            ) : null}
          </div>
        ) : null}
        <div
          className="skills-mcp__summary"
          data-local-state-summary
          data-skills-count={localCounts.skills}
          data-mcp-count={localCounts.mcpServers}
          data-configured-harnesses={localCounts.configuredHarnesses}
          data-diagnostics-count={localCounts.diagnostics}
        >
          <div><strong>{localCounts.skills}</strong><span>Skills</span></div>
          <div><strong>{localCounts.mcpServers}</strong><span>MCP servers</span></div>
          <div><strong>{localCounts.adopted}</strong><span>Adopted</span></div>
          <div><strong>{localCounts.configuredHarnesses}/{localCounts.harnesses}</strong><span>Harness configs</span></div>
          <div><strong>{localCounts.diagnostics}</strong><span>File issues</span></div>
        </div>
        {skillTargetsView.error ? (
          <div
            className="session-error skills-mcp__error"
            role="alert"
            data-skill-targets-error
          >
            <span>{transportDetailMessage(skillTargetsView.error)}</span>
            <button
              type="button"
              className="session-error__retry"
              data-action="retry-skill-targets"
              onClick={() => void refreshSkillTargets()}
            >
              Try again
            </button>
          </div>
        ) : skillTargetsView.busy ? (
          <LoadingLine className="workspace__detail">
            Loading publish targets...
          </LoadingLine>
        ) : null}
        <label className="skills-mcp__search">
          <MagnifyingGlassIcon aria-hidden width={15} height={15} />
          <input
            name="skillsQuery"
            type="search"
            value={skillsQuery}
            onChange={(event) => setSkillsQuery(event.target.value)}
            placeholder="Search skills, MCP servers, and harness configs"
            aria-label="Search skills, MCP servers, and harness configs"
          />
          {skillsQuery ? (
            <button
              type="button"
              data-action="clear-skills-query"
              onClick={() => setSkillsQuery("")}
            >
              Clear
            </button>
          ) : null}
        </label>
        {!localImport ? (
          <LoadingLine className="skills-mcp__empty">
            Scanning local harness homes...
          </LoadingLine>
        ) : (
          <>
            <div className="skills-mcp__grid">
              <section
                className="skills-mcp__panel"
                aria-labelledby="skills-list-heading"
                data-skills-list
              >
                <div className="skills-mcp__panel-head">
                  <h3 id="skills-list-heading">Skills</h3>
                  <span>
                    {visibleSkills.length === localCounts.skills
                      ? countLabel(localCounts.skills, "skill")
                      : `${visibleSkills.length} of ${localCounts.skills}`}
                  </span>
                </div>
                {visibleSkills.length === 0 ? (
                  <p className="skills-mcp__empty">
                    {localCounts.skills === 0
                      ? "No skills found. Add a SKILL.md under a harness skills directory and rescan."
                      : "No skills match this search."}
                  </p>
                ) : (
                  <ul className="skills-mcp__list">
                    {visibleSkills.map((skill) => {
                      const key = skillPublishKey(skill.source, skill.name);
                      const row = skillPublishRow(skillPublishActions.state, key);
                      return (
                        <li
                          key={`${skill.source}:${skill.path}`}
                          data-skill-name={skill.name}
                          data-skill-source={skill.source}
                        >
                          <div className="skills-mcp__item-head">
                            <strong>{skill.name}</strong>
                            <span className="skills-mcp__pill">{skill.source}</span>
                          </div>
                          {skill.description ? <p>{skill.description}</p> : null}
                          <code title={skill.path}>{skill.path}</code>
                          <div className="skills-mcp__item-actions">
                            {row.form ? (
                              <div
                                className="skills-mcp__publish-confirm"
                                role="group"
                                aria-label={`Publish ${skill.name}`}
                              >
                                <label>
                                  <span>Publish to</span>
                                  {skillTargetsView.busy ? (
                                    <LoadingLine className="workspace__detail">
                                      Loading targets...
                                    </LoadingLine>
                                  ) : (
                                    <select
                                      name="skillPublishTarget"
                                      value={row.form.target}
                                      onChange={(event) =>
                                        skillPublishActions.setTarget(key, event.target.value)
                                      }
                                      disabled={row.busy}
                                    >
                                      {skillTargets.map((target) => (
                                        <option key={target.id} value={target.id}>
                                          {skillTargetLabel(target.id)}
                                        </option>
                                      ))}
                                    </select>
                                  )}
                                </label>
                                <label className="skills-mcp__publish-replace">
                                  <input
                                    type="checkbox"
                                    name="skillPublishReplace"
                                    checked={row.form.replace}
                                    onChange={(event) =>
                                      skillPublishActions.setReplace(key, event.target.checked)
                                    }
                                    disabled={row.busy}
                                  />
                                  <span>Replace an existing copy in the target</span>
                                </label>
                                <button
                                  type="button"
                                  data-action="confirm-skill-publish"
                                  onClick={() => confirmSkillPublish(skill)}
                                  disabled={row.busy || !row.form.target}
                                  aria-busy={row.busy || undefined}
                                >
                                  {row.busy ? (
                                    <BusyLabel>Publishing...</BusyLabel>
                                  ) : (
                                    "Confirm publish"
                                  )}
                                </button>
                                <button
                                  type="button"
                                  data-action="cancel-skill-publish"
                                  onClick={() => skillPublishActions.close(key)}
                                  disabled={row.busy}
                                >
                                  Cancel
                                </button>
                              </div>
                            ) : (
                              <button
                                type="button"
                                data-action="open-skill-publish"
                                data-skill-publish={skill.name}
                                onClick={() => beginSkillPublishForm(skill)}
                                disabled={skillTargets.length === 0}
                                title="Copy this skill into another harness global skills root. An existing copy is left untouched."
                              >
                                <DownloadIcon aria-hidden width={13} height={13} />
                                Publish
                              </button>
                            )}
                          </div>
                          {row.error ? (
                            <div
                              className="session-error skills-mcp__publish-error"
                              role="alert"
                              data-skill-publish-error={skill.name}
                              data-skill-publish-result={skill.name}
                            >
                              <span>{transportDetailMessage(row.error)}</span>
                              {row.retryRequest ? (
                                <button
                                  type="button"
                                  className="session-error__retry"
                                  data-action="retry-skill-publish"
                                  onClick={() => retrySkillPublish(key)}
                                >
                                  Try again
                                </button>
                              ) : null}
                            </div>
                          ) : row.notice ? (
                            <p
                              className="skills-mcp__sync-result"
                              role="status"
                              data-skill-publish-result={skill.name}
                            >
                              {transportDetailMessage(row.notice)}
                            </p>
                          ) : null}
                        </li>
                      );
                    })}
                  </ul>
                )}
              </section>
              <section
                className="skills-mcp__panel"
                aria-labelledby="mcp-list-heading"
                data-mcp-list
              >
                <div className="skills-mcp__panel-head">
                  <h3 id="mcp-list-heading">MCP servers</h3>
                  <span>
                    {visibleMcpServers.length === localCounts.mcpServers
                      ? countLabel(localCounts.mcpServers, "server")
                      : `${visibleMcpServers.length} of ${localCounts.mcpServers}`}
                  </span>
                </div>
                {localImport.mcp_error ? (
                  <p className="workspace__error" role="alert">
                    {localImport.mcp_error}
                  </p>
                ) : null}
                {visibleMcpServers.length === 0 ? (
                  <p className="skills-mcp__empty">
                    {localCounts.mcpServers === 0
                      ? "No MCP servers discovered."
                      : "No MCP servers match this search."}
                  </p>
                ) : (
                  <ul className="skills-mcp__list">
                    {visibleMcpServers.map((name) => {
                      const source = mcpAdoptionSource(name, localImport.mcp_adopted);
                      return (
                        <li key={name} data-mcp-name={name}>
                          <div className="skills-mcp__item-head">
                            <strong>{name}</strong>
                            <span className="skills-mcp__pill">
                              {source ? `Adopted from ${source}` : "Baton registry"}
                            </span>
                          </div>
                        </li>
                      );
                    })}
                  </ul>
                )}
                <div className="skills-mcp__sync" data-mcp-sync>
                  {mcpSync.formOpen ? (
                    <div
                      className="skills-mcp__sync-confirm"
                      role="group"
                      aria-label="Confirm MCP sync"
                    >
                      <p className="skills-mcp__sync-title">
                        Sync {countLabel(localCounts.mcpServers, "server")} into:
                      </p>
                      <div className="skills-mcp__sync-targets">
                        {mcpSyncHarnessChoices.map((choice) => (
                          <label key={choice.id}>
                            <input
                              type="checkbox"
                              name="mcpSyncHarness"
                              value={choice.id}
                              checked={mcpSyncTargets.includes(choice.id)}
                              onChange={() => toggleMcpSyncHarness(choice.id)}
                              disabled={mcpSync.busy}
                            />
                            {choice.label}
                          </label>
                        ))}
                      </div>
                      <p className="skills-mcp__sync-detail">
                        Writes the registry servers into each selected harness
                        config. Baton keeps one .bak copy beside a config before
                        changing it and records an audit row for the sync.
                      </p>
                      <div className="skills-mcp__sync-actions">
                        <button
                          type="button"
                          data-action="confirm-mcp-sync"
                          onClick={() => syncMcpServers()}
                          disabled={mcpSync.busy || mcpSyncTargets.length === 0}
                          aria-busy={mcpSync.busy || undefined}
                        >
                          {mcpSync.busy ? <BusyLabel>Syncing...</BusyLabel> : "Confirm sync"}
                        </button>
                        <button
                          type="button"
                          data-action="cancel-mcp-sync"
                          onClick={() => mcpAction.close("sync")}
                          disabled={mcpSync.busy}
                        >
                          Cancel
                        </button>
                      </div>
                    </div>
                  ) : (
                    <button
                      type="button"
                      data-action="open-mcp-sync"
                      onClick={() => mcpAction.open("sync")}
                      disabled={localCounts.mcpServers === 0 || mcpSync.busy}
                      title={
                        localCounts.mcpServers === 0
                          ? "Import MCP servers from a local harness first."
                          : "Write the Baton MCP registry into selected harness configs."
                      }
                    >
                      <DownloadIcon aria-hidden width={13} height={13} />
                      Sync to harnesses
                    </button>
                  )}
                  {mcpSync.failure ? (
                    <div
                      className="session-error skills-mcp__publish-error"
                      role="alert"
                      data-mcp-sync-error
                      data-mcp-sync-result
                    >
                      <span>{transportDetailMessage(mcpSync.failure.message)}</span>
                      <button
                        type="button"
                        className="session-error__retry"
                        data-action="retry-mcp-sync"
                        onClick={() => retryMcpAction("sync")}
                      >
                        Try again
                      </button>
                    </div>
                  ) : mcpSync.notice ? (
                    <p
                      className={
                        mcpSync.notice.tone === "error"
                          ? "workspace__error"
                          : "skills-mcp__sync-result"
                      }
                      role={mcpSync.notice.tone === "error" ? "alert" : "status"}
                      data-mcp-sync-result
                    >
                      {transportDetailMessage(mcpSync.notice.message)}
                    </p>
                  ) : null}
                </div>
                <div className="skills-mcp__sync" data-mcp-restore>
                  {mcpRestore.formOpen ? (
                    <div
                      className="skills-mcp__sync-confirm"
                      role="group"
                      aria-label="Confirm MCP restore"
                    >
                      <p className="skills-mcp__sync-title">
                        Restore from backup for:
                      </p>
                      <div className="skills-mcp__sync-targets">
                        {mcpSyncHarnessChoices.map((choice) => (
                          <label key={choice.id}>
                            <input
                              type="checkbox"
                              name="mcpRestoreHarness"
                              value={choice.id}
                              checked={mcpRestoreTargets.includes(choice.id)}
                              onChange={() => toggleMcpRestoreHarness(choice.id)}
                              disabled={mcpRestore.busy}
                            />
                            {choice.label}
                          </label>
                        ))}
                      </div>
                      <p className="skills-mcp__sync-detail">
                        Replaces each selected harness config with the .bak copy
                        Baton kept before the last sync, then removes that
                        backup. Records an audit row for the restore.
                      </p>
                      <div className="skills-mcp__sync-actions">
                        <button
                          type="button"
                          data-action="confirm-mcp-restore"
                          onClick={() => restoreMcpBackups()}
                          disabled={mcpRestore.busy || mcpRestoreTargets.length === 0}
                          aria-busy={mcpRestore.busy || undefined}
                        >
                          {mcpRestore.busy ? (
                            <BusyLabel>Restoring...</BusyLabel>
                          ) : (
                            "Confirm restore"
                          )}
                        </button>
                        <button
                          type="button"
                          data-action="cancel-mcp-restore"
                          onClick={() => mcpAction.close("restore")}
                          disabled={mcpRestore.busy}
                        >
                          Cancel
                        </button>
                      </div>
                    </div>
                  ) : (
                    <button
                      type="button"
                      data-action="open-mcp-restore"
                      onClick={() => mcpAction.open("restore")}
                      disabled={mcpRestore.busy}
                      title="Restore a harness config from the .bak copy Baton kept before the last sync."
                    >
                      <ReloadIcon aria-hidden width={13} height={13} />
                      Restore from backup
                    </button>
                  )}
                  {mcpRestore.failure ? (
                    <div
                      className="session-error skills-mcp__publish-error"
                      role="alert"
                      data-mcp-restore-error
                      data-mcp-restore-result
                    >
                      <span>{transportDetailMessage(mcpRestore.failure.message)}</span>
                      <button
                        type="button"
                        className="session-error__retry"
                        data-action="retry-mcp-restore"
                        onClick={() => retryMcpAction("restore")}
                      >
                        Try again
                      </button>
                    </div>
                  ) : mcpRestore.notice ? (
                    <p
                      className={
                        mcpRestore.notice.tone === "error"
                          ? "workspace__error"
                          : "skills-mcp__sync-result"
                      }
                      role={mcpRestore.notice.tone === "error" ? "alert" : "status"}
                      data-mcp-restore-result
                    >
                      {transportDetailMessage(mcpRestore.notice.message)}
                    </p>
                  ) : null}
                </div>
                {localImport.mcp_skipped.length > 0 ? (
                  <details className="skills-mcp__more" data-mcp-skipped>
                    <summary>
                      <ChevronRightIcon aria-hidden width={12} height={12} className="disclosure-chevron" />
                      <span>{countLabel(localImport.mcp_skipped.length, "skipped server")}</span>
                    </summary>
                    <ul className="skills-mcp__list">
                      {localImport.mcp_skipped.map((entry) => (
                        <li key={entry}><span>{entry}</span></li>
                      ))}
                    </ul>
                  </details>
                ) : null}
              </section>
            </div>
            <section
              className="skills-mcp__panel skills-mcp__panel--wide"
              aria-labelledby="harness-configs-heading"
              data-harness-configs
            >
              <div className="skills-mcp__panel-head">
                <h3 id="harness-configs-heading">Harness config</h3>
                <span>
                  {localCounts.configuredHarnesses} of {localCounts.harnesses} configured
                </span>
              </div>
              {visibleHarnessConfigs.length === 0 ? (
                <p className="skills-mcp__empty">
                  {localCounts.harnesses === 0
                    ? "No harness settings found."
                    : "No harness configs match this search."}
                </p>
              ) : (
                <ul className="skills-mcp__config-grid">
                  {visibleHarnessConfigs.map((settings) => {
                    const providerName =
                      harnesses.find((harness) => harness.id === settings.provider)?.name ??
                      settings.provider;
                    return (
                      <li
                        key={settings.provider}
                        data-harness-config={settings.provider}
                        data-configured={settings.configured ? "true" : "false"}
                      >
                        <div className="skills-mcp__item-head">
                          <strong>{providerName}</strong>
                          <span className="skills-mcp__pill">
                            {settings.configured ? "Configured" : "Default"}
                          </span>
                        </div>
                        <dl>
                          <div>
                            <dt>Model</dt>
                            <dd>{settings.model || "Harness default"}</dd>
                          </div>
                          <div>
                            <dt>Auth</dt>
                            <dd>
                              {settings.auth_mode || "Default"}
                              {settings.api_key_present ? " (API key present)" : ""}
                            </dd>
                          </div>
                          <div>
                            <dt>Permissions</dt>
                            <dd>{settings.permission_mode || "Default"}</dd>
                          </div>
                        </dl>
                      </li>
                    );
                  })}
                </ul>
              )}
            </section>
            {localImport.diagnostics.length > 0 ? (
              <section
                className="skills-mcp__panel skills-mcp__panel--wide"
                aria-labelledby="skills-diagnostics-heading"
                data-skills-diagnostics
              >
                <div className="skills-mcp__panel-head">
                  <h3 id="skills-diagnostics-heading">File issues</h3>
                  <span>{countLabel(localImport.diagnostics.length, "issue")}</span>
                </div>
                <ul className="skills-mcp__list">
                  {localImport.diagnostics.map((diagnostic) => (
                    <li
                      key={`${diagnostic.source}:${diagnostic.path}:${diagnostic.error}`}
                      data-diagnostic-source={diagnostic.source}
                    >
                      <div className="skills-mcp__item-head">
                        <strong>{diagnostic.source}</strong>
                        <span className="skills-mcp__pill">Needs attention</span>
                      </div>
                      <p>{diagnostic.error}</p>
                      <code title={diagnostic.path}>{diagnostic.path}</code>
                    </li>
                  ))}
                </ul>
              </section>
            ) : null}
          </>
        )}
      </section>
      ) : null}
      {!chooseProjectView && workspaceSection === "automations" ? (
      <section className="automations" aria-labelledby="automations-heading" data-automations>
        <div className="section-header">
          <h2 id="automations-heading">Automations</h2>
          <div className="section-header__actions">
            <button
              type="button"
              data-action="refresh-automations"
              onClick={() => void refreshSchedules()}
              disabled={schedulePageBusy}
              aria-busy={
                (schedulePageBusy && schedulePage.action === "refresh") || undefined
              }
            >
              {schedulePageBusy && schedulePage.action === "refresh" ? (
                <BusyLabel>Refreshing...</BusyLabel>
              ) : (
                "Refresh"
              )}
            </button>
          </div>
        </div>
        <div className="automations__tabs" role="tablist" aria-label="Automations views">
          <button
            type="button"
            role="tab"
            id="automations-tab-list"
            aria-selected={automationTab === "automations"}
            aria-controls="automations-panel-list"
            data-action="automations-tab"
            data-tab="automations"
            onClick={() => setAutomationTab("automations")}
          >
            Automations
          </button>
          <button
            type="button"
            role="tab"
            id="automations-tab-runs"
            aria-selected={automationTab === "runs"}
            aria-controls="automations-panel-runs"
            data-action="automations-tab"
            data-tab="runs"
            onClick={() => {
              setAutomationTab("runs");
              void refreshAllScheduleRuns();
            }}
            aria-busy={
              (automationTab === "runs" &&
                schedulePageBusy &&
                schedulePage.action === "runs") ||
              undefined
            }
          >
            {automationTab === "runs" &&
            schedulePageBusy &&
            schedulePage.action === "runs" ? (
              <BusyLabel>Runs</BusyLabel>
            ) : (
              "Runs"
            )}
          </button>
        </div>
        <p className="workspace__detail">
          Run a prompt on a five-field cron schedule in the host's local time.
          The Baton host owns scheduling and records every change in the audit
          log.
        </p>
        <div
          className="automations__summary"
          data-schedule-summary
          data-total-count={scheduleStats.total}
          data-active-count={scheduleStats.active}
          data-paused-count={scheduleStats.paused}
        >
          <div><strong>{scheduleStats.active}</strong><span>Active</span></div>
          <div><strong>{scheduleStats.paused}</strong><span>Paused</span></div>
          <div><strong>{scheduleStats.total}</strong><span>Total</span></div>
        </div>
        {automationTab === "automations" ? (
        <div
          className="automations__grid"
          role="tabpanel"
          id="automations-panel-list"
          aria-labelledby="automations-tab-list"
        >
          <section
            className="automations__templates"
            aria-labelledby="automation-templates-heading"
            data-automation-templates
          >
            <div className="automations__panel-head">
              <h3 id="automation-templates-heading">Start from a template</h3>
              <span>{AUTOMATION_TEMPLATES.length} starters</span>
            </div>
            <ul className="automations__template-list">
              {AUTOMATION_TEMPLATES.map((template) => (
                <li key={template.id}>
                  <button
                    type="button"
                    data-action="automation-template"
                    data-template={template.id}
                    aria-pressed={
                      scheduleForm.cron === template.cron &&
                      scheduleForm.prompt === template.prompt
                    }
                    onClick={() => {
                      setScheduleNotice(null);
                      setScheduleForm((current) =>
                        applyAutomationTemplate(template, current.thread),
                      );
                    }}
                  >
                    <span className="automations__template-category">
                      {template.category}
                    </span>
                    <strong>{template.label}</strong>
                    <span className="automations__template-description">
                      {template.description}
                    </span>
                  </button>
                </li>
              ))}
              <li className="automations__template-add">
                <button
                  type="button"
                  data-action="automation-template"
                  data-template="new"
                  aria-pressed={!scheduleForm.cron && !scheduleForm.prompt}
                  onClick={() => {
                    setScheduleNotice(null);
                    setScheduleForm((current) =>
                      blankAutomationForm(current.thread),
                    );
                  }}
                >
                  <PlusIcon aria-hidden width={13} height={13} />
                  <strong>Add new</strong>
                </button>
              </li>
            </ul>
          </section>
          <section
            className="automations__panel"
            aria-labelledby="automation-create-heading"
            data-automation-form
          >
            <div className="automations__panel-head">
              <h3 id="automation-create-heading">New automation</h3>
              <span>Host schedule</span>
            </div>
            <label>
              Thread
              <select
                name="automationThread"
                value={scheduleForm.thread}
                disabled={threads.length === 0}
                onChange={(event) => {
                  setScheduleNotice(null);
                  setScheduleForm((current) => ({
                    ...current,
                    thread: event.target.value,
                  }));
                }}
              >
                {threads.length === 0 ? (
                  <option value="">No threads available</option>
                ) : null}
                {threads.map((entry) => (
                  <option key={entry.id} value={entry.id}>
                    {entry.title || entry.provider}
                  </option>
                ))}
              </select>
            </label>
            <label>
              Cron
              <input
                name="automationCron"
                type="text"
                value={scheduleForm.cron}
                placeholder="*/15 * * * *"
                onChange={(event) => {
                  setScheduleNotice(null);
                  setScheduleForm((current) => ({
                    ...current,
                    cron: event.target.value,
                  }));
                }}
              />
            </label>
            <label>
              Prompt
              <textarea
                name="automationPrompt"
                rows={3}
                value={scheduleForm.prompt}
                placeholder="Run the checks and summarize failures"
                onChange={(event) => {
                  setScheduleNotice(null);
                  setScheduleForm((current) => ({
                    ...current,
                    prompt: event.target.value,
                  }));
                }}
              />
            </label>
            {scheduleFormError && (scheduleForm.cron || scheduleForm.prompt) ? (
              <p className="automations__hint" data-automation-form-error>
                {scheduleFormError}
              </p>
            ) : null}
            <div className="automations__form-actions">
              <span>Local time, five fields: minute hour day month weekday</span>
              <button
                type="button"
                data-action="add-schedule"
                onClick={() => void createSchedule()}
                disabled={schedulePageBusy || Boolean(scheduleFormError)}
                aria-busy={
                  (schedulePageBusy && schedulePage.action === "create") || undefined
                }
              >
                {schedulePageBusy && schedulePage.action === "create" ? (
                  <BusyLabel>Adding...</BusyLabel>
                ) : (
                  "Add automation"
                )}
              </button>
            </div>
            {schedulePage.error && schedulePage.retryAction === "create" ? (
              <ScheduleError
                message={transportDetailMessage(schedulePage.error)}
                onRetry={retrySchedulePage}
              />
            ) : null}
          </section>
          <section
            className="automations__panel automations__panel--list"
            aria-labelledby="automation-list-heading"
          >
            <div className="automations__panel-head">
              <h3 id="automation-list-heading">Scheduled runs</h3>
              <span>
                {visibleSchedules.length === scheduleStats.total
                  ? countLabel(scheduleStats.total, "automation")
                  : `${visibleSchedules.length} of ${scheduleStats.total}`}
              </span>
            </div>
            <label className="automations__search">
              <MagnifyingGlassIcon aria-hidden width={15} height={15} />
              <input
                name="automationQuery"
                type="search"
                value={scheduleQuery}
                onChange={(event) => setScheduleQuery(event.target.value)}
                placeholder="Search automations"
                aria-label="Search automations"
              />
              {scheduleQuery ? (
                <button
                  type="button"
                  data-action="clear-automation-query"
                  onClick={() => setScheduleQuery("")}
                >
                  Clear
                </button>
              ) : null}
            </label>
            {schedulePage.error && schedulePage.retryAction === "refresh" ? (
              <ScheduleError
                message={transportDetailMessage(schedulePage.error)}
                onRetry={retrySchedulePage}
              />
            ) : null}
            {!schedulesLoaded ||
            (schedulePageBusy &&
              schedulePage.action === "refresh" &&
              schedules.length === 0) ? (
              <LoadingLine className="automations__empty">Loading automations...</LoadingLine>
            ) : visibleSchedules.length === 0 ? (
              schedulePage.error && schedulePage.retryAction === "refresh" ? null : (
                <p className="automations__empty">
                  {scheduleStats.total === 0
                    ? "No automations yet. Create one to post a prompt into a thread on a cron schedule."
                    : "No automations match this search."}
                </p>
              )
            ) : (
              <ul className="automations__list">
                {visibleSchedules.map((row) => {
                  const rowAction = scheduleActionRow(scheduleActions.state, row.id);
                  const runsOpen = scheduleRunOpen === row.id;
                  return (
                    <li
                      key={row.id}
                      data-schedule-id={row.id}
                      data-schedule-enabled={row.enabled ? "true" : "false"}
                    >
                      <div className="automations__item-head">
                        <strong title={row.prompt}>{row.prompt}</strong>
                        <span className="automations__pill" data-schedule-status>
                          {row.enabled ? "Active" : "Paused"}
                        </span>
                      </div>
                      <div className="automations__meta">
                        <code>{row.expression}</code>
                        <span>Thread: {scheduleThreadLabel(row, threads)}</span>
                      </div>
                      <div className="automations__meta">
                        <span>Next: {formatScheduleTimestamp(row.next_run_at)}</span>
                        <span>Last: {formatScheduleTimestamp(row.last_run_at)}</span>
                      </div>
                      {row.last_run ? (
                        <div className="automations__meta" data-schedule-last-run>
                          <span
                            className="automations__run-status"
                            data-run-status={row.last_run.status}
                          >
                            {row.last_run.status}
                          </span>
                          <span>
                            {row.last_run.trigger} run at{" "}
                            {formatScheduleTimestamp(row.last_run.created_at)}
                          </span>
                        </div>
                      ) : null}
                      <div className="automations__actions">
                        <button
                          type="button"
                          data-action="run-schedule"
                          onClick={() => void triggerSchedule(row)}
                          disabled={rowAction.busy}
                          aria-busy={
                            (rowAction.busy && rowAction.action === "trigger") || undefined
                          }
                        >
                          {rowAction.busy && rowAction.action === "trigger" ? (
                            <Spinner />
                          ) : (
                            <PlayIcon aria-hidden width={13} height={13} />
                          )}
                          {rowAction.busy && rowAction.action === "trigger"
                            ? "Running..."
                            : "Run now"}
                        </button>
                        <button
                          type="button"
                          data-action="toggle-schedule-runs"
                          aria-expanded={runsOpen}
                          aria-busy={
                            (rowAction.busy && rowAction.action === "runs") || undefined
                          }
                          disabled={rowAction.busy}
                          onClick={() => toggleScheduleRuns(row)}
                        >
                          {rowAction.busy && rowAction.action === "runs" ? (
                            <Spinner />
                          ) : (
                            <ClockIcon aria-hidden width={13} height={13} />
                          )}
                          {rowAction.busy && rowAction.action === "runs"
                            ? "Loading..."
                            : runsOpen
                              ? "Hide runs"
                              : "Runs"}
                        </button>
                        <button
                          type="button"
                          data-action={row.enabled ? "pause-schedule" : "resume-schedule"}
                          onClick={() => void setScheduleEnabled(row, !row.enabled)}
                          disabled={rowAction.busy}
                          aria-busy={
                            (rowAction.busy &&
                              (rowAction.action === "pause" ||
                                rowAction.action === "resume")) ||
                            undefined
                          }
                        >
                          {rowAction.busy &&
                          (rowAction.action === "pause" ||
                            rowAction.action === "resume") ? (
                            <BusyLabel>
                              {rowAction.action === "pause"
                                ? "Pausing..."
                                : "Resuming..."}
                            </BusyLabel>
                          ) : (
                            <>
                              {row.enabled ? (
                                <PauseIcon aria-hidden width={13} height={13} />
                              ) : (
                                <PlayIcon aria-hidden width={13} height={13} />
                              )}
                              {row.enabled ? "Pause" : "Resume"}
                            </>
                          )}
                        </button>
                        {pendingScheduleDelete === row.id ? (
                          <>
                            <button
                              type="button"
                              data-action="confirm-remove-schedule"
                              onClick={() => void removeSchedule(row)}
                              disabled={rowAction.busy}
                              aria-busy={
                                (rowAction.busy && rowAction.action === "remove") ||
                                undefined
                              }
                            >
                              {rowAction.busy && rowAction.action === "remove" ? (
                                <BusyLabel>Removing...</BusyLabel>
                              ) : (
                                <>
                                  <TrashIcon aria-hidden width={13} height={13} />
                                  Confirm remove
                                </>
                              )}
                            </button>
                            <button
                              type="button"
                              data-action="cancel-remove-schedule"
                              onClick={() => setPendingScheduleDelete(null)}
                              disabled={rowAction.busy && rowAction.action === "remove"}
                            >
                              Cancel
                            </button>
                          </>
                        ) : (
                          <button
                            type="button"
                            data-action="remove-schedule"
                            onClick={() => setPendingScheduleDelete(row.id)}
                            disabled={rowAction.busy}
                          >
                            <TrashIcon aria-hidden width={13} height={13} />
                            Remove
                          </button>
                        )}
                      </div>
                      {rowAction.error ? (
                        <ScheduleError
                          scheduleId={row.id}
                          message={transportDetailMessage(rowAction.error)}
                          onRetry={() => retryScheduleAction(row)}
                        />
                      ) : null}
                      {runsOpen ? (
                        <ul
                          className="automations__runs"
                          data-schedule-runs={row.id}
                          aria-label="Recent runs"
                        >
                          {rowAction.busy && rowAction.action === "runs" ? (
                            <li className="automations__run-empty">
                              <LoadingLine className="automations__run-empty">
                                Loading runs...
                              </LoadingLine>
                            </li>
                          ) : (scheduleRuns[row.id] ?? []).length === 0 ? (
                            <li className="automations__run-empty">No runs recorded yet.</li>
                          ) : (
                            (scheduleRuns[row.id] ?? []).map((run) => (
                              <li key={run.id} data-run-id={run.id} data-run-trigger={run.trigger}>
                                <span
                                  className="automations__run-status"
                                  data-run-status={run.status}
                                >
                                  {run.status}
                                </span>
                                <span>{run.trigger}</span>
                                <span>{formatScheduleTimestamp(run.created_at)}</span>
                                {run.error ? <span>{run.error}</span> : null}
                              </li>
                            ))
                          )}
                        </ul>
                      ) : null}
                    </li>
                  );
                })}
              </ul>
            )}
          </section>
        </div>
        ) : (
          <section
            className="automations__panel"
            role="tabpanel"
            id="automations-panel-runs"
            aria-labelledby="automations-tab-runs"
            data-automation-runs
          >
            <div className="automations__panel-head">
              <h3>Recent runs</h3>
              <span>
                {allScheduleRuns.length === 0
                  ? "No runs"
                  : countLabel(allScheduleRuns.length, "run")}
              </span>
            </div>
            {schedulePageBusy &&
            schedulePage.action === "runs" &&
            allScheduleRuns.length === 0 ? (
              <LoadingLine className="automations__empty">Loading runs...</LoadingLine>
            ) : schedulePage.error && schedulePage.retryAction === "runs" ? (
              <ScheduleError
                message={transportDetailMessage(schedulePage.error)}
                onRetry={retrySchedulePage}
              />
            ) : allScheduleRuns.length === 0 ? (
              <p className="automations__empty">
                No automation runs yet. Run one now from the Automations tab or
                wait for its next cron tick.
              </p>
            ) : (
              <ul className="automations__list" data-automation-run-list>
                {allScheduleRuns.map((run) => {
                  const source = scheduleRunSource(run, schedules);
                  return (
                    <li key={run.id} data-automation-run={run.id} data-run-trigger={run.trigger}>
                      <div className="automations__item-head">
                        <strong title={source.prompt}>
                          {source.prompt || "(automation removed)"}
                        </strong>
                        <span
                          className="automations__run-status"
                          data-run-status={run.status}
                        >
                          {run.status}
                        </span>
                      </div>
                      <div className="automations__meta">
                        {source.expression ? <code>{source.expression}</code> : null}
                        <span>{run.trigger}</span>
                        <span>{formatScheduleTimestamp(run.created_at)}</span>
                        {run.error ? <span>{run.error}</span> : null}
                      </div>
                    </li>
                  );
                })}
              </ul>
            )}
          </section>
        )}
        {scheduleNotice ? (
          <p className="workspace__detail" role="status" data-schedule-notice>
            {scheduleNotice}
          </p>
        ) : null}
        <p className="automations__footnote">
          Schedules fire while baton serve is running. Pausing stops due ticks;
          resuming recomputes the next run so a long pause does not replay
          missed ticks.
        </p>
      </section>
      ) : null}
      {!chooseProjectView && workspaceSection === "tasks" ? (
        <TasksPage
          report={tasksView.report}
          busy={tasksView.busy}
          loading={tasksView.loading}
          error={tasksView.error}
          query={taskQuery}
          taskStarts={taskStarts.state}
          notice={taskNotice}
          onQuery={setTaskQuery}
          onRefresh={() => void refreshTasks()}
          onStart={(target) => void startTask(target)}
          onRetry={retryTaskStart}
        />
      ) : null}
      {!chooseProjectView && workspaceSection === "settings" ? (
      <section className="settings" aria-labelledby="settings-heading" data-settings>
        <div className="section-header">
          <h2 id="settings-heading">Settings</h2>
        </div>
        <nav className="settings-nav" aria-label="Settings sections">
          <button
            type="button"
            data-settings-nav="general"
            onClick={() =>
              document
                .getElementById("settings-general")
                ?.scrollIntoView({ block: "start" })
            }
          >
            <GearIcon aria-hidden width={13} height={13} />
            <span>General</span>
          </button>
          <button
            type="button"
            data-settings-nav="project"
            onClick={() =>
              document
                .getElementById("settings-project")
                ?.scrollIntoView({ block: "start" })
            }
          >
            <CubeIcon aria-hidden width={13} height={13} />
            <span>Project</span>
          </button>
          <button
            type="button"
            data-settings-nav="accounts"
            onClick={() =>
              document
                .getElementById("settings-accounts")
                ?.scrollIntoView({ block: "start" })
            }
          >
            <PersonIcon aria-hidden width={13} height={13} />
            <span>Accounts</span>
          </button>
          <button
            type="button"
            data-settings-nav="remote"
            onClick={() =>
              document
                .getElementById("settings-remote")
                ?.scrollIntoView({ block: "start" })
            }
          >
            <GlobeIcon aria-hidden width={13} height={13} />
            <span>Remote access</span>
          </button>
          <button
            type="button"
            data-settings-nav="openbrowser"
            onClick={() =>
              document
                .getElementById("openbrowser-heading")
                ?.scrollIntoView({ block: "start" })
            }
          >
            <RocketIcon aria-hidden width={13} height={13} />
            <span>OpenBrowser</span>
          </button>
          <button
            type="button"
            data-settings-nav="shortcuts"
            onClick={() =>
              document
                .getElementById("settings-shortcuts")
                ?.scrollIntoView({ block: "start" })
            }
          >
            <KeyboardIcon aria-hidden width={13} height={13} />
            <span>Shortcuts</span>
          </button>
        </nav>
        <h3 id="settings-general">General</h3>
        {helperUpdateVisible ? (
          <div
            className="settings-update"
            data-settings-update
            data-update-kind={helperUpdate.kind}
            data-update-state={updateAction.state.phase}
          >
            <p className="settings-update__message">
              {update.notice ?? helperUpdate.message}
            </p>
            {helperUpdate.kind !== "none" ? (
              <button
                type="button"
                data-action="update-helper"
                onClick={() => void applyHelperUpdate()}
                disabled={update.busy}
                aria-busy={update.busy || undefined}
              >
                {update.busy ? (
                  <BusyLabel>Updating...</BusyLabel>
                ) : (
                  helperUpdate.actionLabel
                )}
              </button>
            ) : null}
          </div>
        ) : null}
        <div className="picker-row">
          <label>
            Theme
            <select
              name="theme"
              value={theme}
              onChange={(event) => {
                setTheme(event.target.value);
                void chrome.storage.local.set({ theme: event.target.value });
              }}
            >
              <option value="system">System</option>
              <option value="light">Light</option>
              <option value="dark">Dark</option>
            </select>
          </label>
          <label>
            Accent
            <input
              name="accent"
              type="color"
              value={accent}
              onChange={(event) => {
                setAccent(event.target.value);
                void chrome.storage.local.set({ accent: event.target.value });
              }}
            />
          </label>
          <label className="settings__checkbox">
            <input
              name="customColors"
              type="checkbox"
              checked={customColors}
              onChange={(event) => {
                setCustomColors(event.target.checked);
                void chrome.storage.local.set({
                  customColors: event.target.checked,
                });
              }}
            />
            Custom colors
          </label>
          {customColors ? (
            <>
              <label>
                Background
                <input
                  name="themeBg"
                  type="color"
                  value={themeBg}
                  onChange={(event) => {
                    setThemeBg(event.target.value);
                    void chrome.storage.local.set({ themeBg: event.target.value });
                  }}
                />
              </label>
              <label>
                Text
                <input
                  name="themeText"
                  type="color"
                  value={themeText}
                  onChange={(event) => {
                    setThemeText(event.target.value);
                    void chrome.storage.local.set({ themeText: event.target.value });
                  }}
                />
              </label>
            </>
          ) : null}
          <label className="settings__checkbox">
            <input
              name="notificationsEnabled"
              type="checkbox"
              checked={notificationsEnabled}
              onChange={(event) => {
                setNotificationsEnabled(event.target.checked);
                void chrome.storage.local.set({
                  notificationsEnabled: event.target.checked,
                });
              }}
            />
            Notifications
          </label>
        </div>
        <div className="picker-row">
          <label>
            Default working directory
            <input
              name="defaultCwd"
              type="text"
              value={defaultCwd}
              onChange={(event) => {
                setDefaultCwdPickError(null);
                setDefaultCwd(event.target.value);
              }}
            />
          </label>
          <button
            type="button"
            data-action="pick-default-cwd"
            onClick={() => void pickDefaultCwd()}
            disabled={defaultCwdPicking}
            aria-busy={defaultCwdPicking || undefined}
          >
            {defaultCwdPicking ? (
              <BusyLabel>Waiting for folder...</BusyLabel>
            ) : (
              "Select folder"
            )}
          </button>
          <button
            type="button"
            data-action="save-default-cwd"
            onClick={() => {
              void chrome.storage.local.set({ defaultCwd });
              setProjectRootHint("");
              setCwd(defaultCwd);
            }}
          >
            Save directory
          </button>
        </div>
        {defaultCwdPickError ? (
          <div
            className="session-error session-error--row"
            role="alert"
            data-default-cwd-error
          >
            <span>{transportDetailMessage(defaultCwdPickError)}</span>
            <button
              type="button"
              className="session-error__retry"
              data-action="retry-default-cwd-pick"
              onClick={() => void pickDefaultCwd()}
            >
              Try again
            </button>
          </div>
        ) : null}
        <h3>Agent launch defaults</h3>
        <div className="picker-row">
          <label>
            Harness
            <select
              name="defaultHarness"
              disabled={launchView.busy}
              value={launchForm.harness}
              onChange={(event) => {
                launchSave.edit(LAUNCH_SAVE_KEY);
                setLaunchForm((current) => ({
                  ...current,
                  harness: event.target.value,
                }));
              }}
            >
              <option value="">First available</option>
              {harnesses.map((harness) => (
                <option key={harness.id} value={harness.id}>
                  {harness.name}
                </option>
              ))}
            </select>
          </label>
          <label>
            Model
            <input
              name="defaultModel"
              disabled={launchView.busy}
              type="text"
              value={launchForm.model}
              onChange={(event) => {
                launchSave.edit(LAUNCH_SAVE_KEY);
                setLaunchForm((current) => ({
                  ...current,
                  model: event.target.value,
                }));
              }}
              placeholder="Use harness default"
            />
          </label>
          <label>
            Effort
            <input
              name="defaultEffort"
              disabled={launchView.busy}
              type="text"
              value={launchForm.effort}
              onChange={(event) => {
                launchSave.edit(LAUNCH_SAVE_KEY);
                setLaunchForm((current) => ({
                  ...current,
                  effort: event.target.value,
                }));
              }}
              placeholder="Use harness default"
            />
          </label>
          <button
            type="button"
            data-action="save-launch-defaults"
            onClick={() => void saveLaunchDefaults()}
            disabled={launchView.busy}
            aria-busy={launchView.busy || undefined}
          >
            {launchView.busy ? <BusyLabel>Saving...</BusyLabel> : "Save defaults"}
          </button>
          {launchView.saved ? (
            <span className="workspace__detail" data-launch-saved>
              Launch defaults saved
            </span>
          ) : null}
          {launchView.error ? (
            <div
              className="session-error session-error--row"
              role="alert"
              data-launch-save-error
            >
              <span>{transportDetailMessage(launchView.error)}</span>
              <button
                type="button"
                className="session-error__retry"
                data-action="retry-launch-save"
                onClick={() => retryLaunchSave()}
              >
                Try again
              </button>
            </div>
          ) : null}
        </div>
        <h3 id="settings-accounts">Accounts</h3>
        <p className="workspace__detail">
          Harness profiles from Baton config. Switching applies to new turns;
          a thread with a pinned profile keeps it.
        </p>
        <ProviderSetup
          harnesses={harnesses}
          profiles={profileCatalog}
          onConnected={handleProviderConnected}
        />
        {profileCatalog ? (
          profileCatalog.providers.map((provider) => {
            const active = provider.profiles.find((profile) => profile.active);
            const row = profileActionRow(profileActions.state, provider.id);
            return (
              <div
                className="picker-row"
                key={provider.id}
                data-profile-provider={provider.id}
                data-profile-active={active?.name ?? provider.active}
              >
                <label>
                  <span className="settings__provider-label">
                    <BrandLogo id={provider.id} size={13} />
                    {provider.name}
                  </span>
                  <select
                    name={`profile-${provider.id}`}
                    value={profileForms[provider.id] ?? provider.active}
                    onChange={(event) => {
                      setProfileMessage(null);
                      setProfileForms((current) => ({
                        ...current,
                        [provider.id]: event.target.value,
                      }));
                    }}
                  >
                    {provider.profiles.map((profile) => (
                      <option key={profile.name} value={profile.name}>
                        {profileOptionLabel(profile)}
                      </option>
                    ))}
                  </select>
                </label>
                <span className="workspace__detail">
                  {[active?.description, active?.model]
                    .filter(Boolean)
                    .join(", ")}
                </span>
                <button
                  type="button"
                  data-action="use-profile"
                  data-provider={provider.id}
                  disabled={row.busy}
                  aria-busy={row.busy || undefined}
                  onClick={() => void useProfile(provider.id)}
                >
                  {row.busy ? (
                    <BusyLabel>Switching...</BusyLabel>
                  ) : (
                    "Use account"
                  )}
                </button>
                {row.error ? (
                  <div
                    className="session-error session-error--row automations__error"
                    role="alert"
                    data-profile-action-error={provider.id}
                  >
                    <span>{transportDetailMessage(row.error)}</span>
                    <button
                      type="button"
                      className="session-error__retry"
                      data-action="retry-profile-action"
                      data-provider={provider.id}
                      onClick={() => retryProfileAction(provider.id)}
                    >
                      Try again
                    </button>
                  </div>
                ) : null}
              </div>
            );
          })
        ) : (
          <LoadingLine>Loading accounts...</LoadingLine>
        )}
        {profileMessage ? (
          <p className="workspace__detail" role="status" data-profile-message>
            {transportDetailMessage(profileMessage)}
        </p>
        ) : null}
        <h3 id="settings-project">Current project</h3>
        <p className="workspace__detail" data-project-cwd>
          {thread?.cwd ?? "No thread selected"}
        </p>
        <p className="workspace__detail" data-project-provider>
          {thread ? `${thread.provider}${thread.model ? `, ${thread.model}` : ""}` : ""}
        </p>
        <div className="picker-row">
          <label>
            Project name
            <input
              name="projectName"
              disabled={projectView.busy}
              type="text"
              value={projectForm.name}
              onChange={(event) => {
                projectSave.edit(projectKey);
                setProjectForm((current) => ({
                  ...current,
                  name: event.target.value,
                }));
              }}
              placeholder="Optional display name"
            />
          </label>
          <label>
            Default model
            <input
              name="projectModel"
              disabled={projectView.busy}
              type="text"
              value={projectForm.model}
              onChange={(event) => {
                projectSave.edit(projectKey);
                setProjectForm((current) => ({
                  ...current,
                  model: event.target.value,
                }));
              }}
              placeholder="Use harness default"
            />
          </label>
          <label>
            Default effort
            <input
              name="projectEffort"
              disabled={projectView.busy}
              type="text"
              value={projectForm.effort}
              onChange={(event) => {
                projectSave.edit(projectKey);
                setProjectForm((current) => ({
                  ...current,
                  effort: event.target.value,
                }));
              }}
              placeholder="Use harness default"
            />
          </label>
          <button
            type="button"
            data-action="save-project-settings"
            onClick={() => void saveProjectSettings()}
            disabled={projectView.busy}
            aria-busy={projectView.busy || undefined}
          >
            {projectView.busy ? <BusyLabel>Saving...</BusyLabel> : "Save project"}
          </button>
          {projectView.saved ? (
            <span className="workspace__detail" data-project-saved>
              Project settings saved
            </span>
          ) : null}
          {projectView.error ? (
            <div
              className="session-error session-error--row"
              role="alert"
              data-project-save-error
            >
              <span>{transportDetailMessage(projectView.error)}</span>
              <button
                type="button"
                className="session-error__retry"
                data-action="retry-project-save"
                onClick={() => retryProjectSave()}
              >
                Try again
              </button>
            </div>
          ) : null}
        </div>
        <h3>Git settings</h3>
        <p className="workspace__detail" data-git-cwd>
          {gitCwd || "No project directory"}
        </p>
        <p className="workspace__detail">
          Effective values. Save writes this repository's local config; empty
          removes the local override.
        </p>
        {gitView.phase === "loading" ? (
          <LoadingLine>Loading git settings...</LoadingLine>
        ) : gitView.phase === "unavailable" ? (
          <p className="workspace__detail">Not a git repository.</p>
        ) : gitView.phase === "failed" ? (
          <div
            className="session-error files__error"
            role="alert"
            data-git-error
          >
            <span>{transportDetailMessage(gitView.error ?? "")}</span>
            <button
              type="button"
              className="session-error__retry"
              data-action="retry-git-settings"
              onClick={() => retryGitSettings()}
            >
              Try again
            </button>
          </div>
        ) : (
          <div className="picker-row" data-git-settings data-git-state={gitView.phase}>
            <label>
              Name
              <input
                name="gitName"
                type="text"
                value={gitForm.name}
                disabled={!gitView.editable}
                onChange={(event) => {
                  gitSettings.edit();
                  setGitForm((current) => ({
                    ...current,
                    name: event.target.value,
                  }));
                }}
              />
            </label>
            <label>
              Email
              <input
                name="gitEmail"
                type="email"
                value={gitForm.email}
                disabled={!gitView.editable}
                onChange={(event) => {
                  gitSettings.edit();
                  setGitForm((current) => ({
                    ...current,
                    email: event.target.value,
                  }));
                }}
              />
            </label>
            <label>
              Default branch
              <input
                name="gitDefaultBranch"
                type="text"
                value={gitForm.default_branch}
                disabled={!gitView.editable}
                onChange={(event) => {
                  gitSettings.edit();
                  setGitForm((current) => ({
                    ...current,
                    default_branch: event.target.value,
                  }));
                }}
              />
            </label>
            <button
              type="button"
              data-action="save-git-settings"
              disabled={!gitView.editable}
              aria-busy={gitView.saving || undefined}
              onClick={() => saveGitSettings()}
            >
              {gitView.saving ? (
                <BusyLabel>Saving...</BusyLabel>
              ) : (
                "Save git settings"
              )}
            </button>
            {gitView.saved ? (
              <span className="workspace__detail" data-git-saved>
                Git settings saved
              </span>
            ) : null}
            {gitView.error ? (
              <div
                className="session-error session-error--row"
                role="alert"
                data-git-save-error
              >
                <span>{transportDetailMessage(gitView.error)}</span>
                <button
                  type="button"
                  className="session-error__retry"
                  data-action="retry-git-settings"
                  onClick={() => retryGitSettings()}
                >
                  Try again
                </button>
              </div>
            ) : null}
          </div>
        )}
        <RemoteAccessPanel
          view={remoteAccessPanel}
          onEnable={() => void runRemoteAction("enable")}
          onDisable={() => void runRemoteAction("disable")}
          onPair={() => void runRemoteAction("pair")}
          onRevoke={(id) => void runRemoteAction("revoke", id)}
          onRetryLoad={() => void refreshRemoteAccess()}
          onRetryAction={() => retryRemoteAction()}
        />
        <h3 id="settings-shortcuts">Keyboard shortcuts</h3>
        <ul className="grant-list" data-shortcuts>
          <li><span>Toggle sidebar</span><span className="tab-origin">Ctrl+B or Cmd+B</span></li>
          <li><span>Command palette</span><span className="tab-origin">Ctrl+K or Cmd+K</span></li>
          <li><span>History back/forward</span><span className="tab-origin">Ctrl+[ / Ctrl+] or Cmd+[ / Cmd+]</span></li>
          <li><span>Toggle right panel</span><span className="tab-origin">Ctrl+Alt+B, Cmd+Alt+B, or Alt+L</span></li>
          <li><span>Open files</span><span className="tab-origin">Ctrl+Shift+E or Cmd+Shift+E</span></li>
          <li><span>Open changes</span><span className="tab-origin">Ctrl+Shift+G, Cmd+Shift+G, or Alt+C</span></li>
          <li><span>Find in transcript</span><span className="tab-origin">Ctrl+F or Cmd+F</span></li>
          <li><span>New thread</span><span className="tab-origin">Alt+N</span></li>
          <li><span>Expand tool calls</span><span className="tab-origin">Alt+Shift+T, or Ctrl+T / Cmd+T when the browser passes it through</span></li>
          <li><span>Change reasoning effort</span><span className="tab-origin">Shift+Up or Shift+Down in the prompt</span></li>
          <li><span>Cycle threads</span><span className="tab-origin">Alt+Left or Alt+Right</span></li>
          <li><span>Jump to thread</span><span className="tab-origin">Ctrl+Shift+1..9</span></li>
          <li><span>Toggle terminal</span><span className="tab-origin">Alt+T</span></li>
          <li><span>Open Skills and MCP</span><span className="tab-origin">Alt+I</span></li>
          <li><span>Open automations</span><span className="tab-origin">Alt+O</span></li>
          <li><span>Open tasks</span><span className="tab-origin">Alt+K</span></li>
          <li><span>Open usage</span><span className="tab-origin">Alt+U</span></li>
          <li><span>Open activity</span><span className="tab-origin">Alt+A</span></li>
          <li><span>Open settings</span><span className="tab-origin">Alt+S</span></li>
          <li><span>Terminal search</span><span className="tab-origin">Ctrl+F or Cmd+F in terminal</span></li>
        </ul>
      </section>
      ) : null}
      {!chooseProjectView && workspaceSection === "openbrowser" ? (
      <section className="openbrowser" aria-labelledby="openbrowser-heading">
        <div className="section-header">
          <h2 id="openbrowser-heading">OpenBrowser</h2>
          <a
            href={openBrowser?.star_url ?? "https://github.com/billy-enrizky/openbrowser-ai"}
            target="_blank"
            rel="noreferrer"
          >
            Star on GitHub
          </a>
        </div>
        {openBrowser ? (
          <>
            <p className="workspace__detail" data-openbrowser>
              {openBrowser.cli.installed
                ? `CLI ${openBrowser.cli.version ?? "installed"}`
                : "CLI not installed"}
              {openBrowser.skills_installed ? ", skills installed" : ""}
            </p>
            <p className="workspace__detail">
              {[
                openBrowser.installers.python
                  ? `Python ${openBrowser.installers.python}`
                  : "Python 3.12+ missing",
                openBrowser.installers.uv ? "uv" : null,
                openBrowser.installers.pipx ? "pipx" : null,
                openBrowser.installers.pip ? "pip" : null,
                openBrowser.installers.npx ? "npx" : null,
              ]
                .filter(Boolean)
                .join(", ")}
            </p>
            {openBrowserView.ensure.busy ? (
              <LoadingLine>Setting up OpenBrowser...</LoadingLine>
            ) : null}
            {openBrowserView.ensure.message ? (
              <p
                className="workspace__detail"
                data-openbrowser-ensure
                role={openBrowserView.ensure.failed ? "alert" : "status"}
              >
                {transportDetailMessage(openBrowserView.ensure.message)}
              </p>
            ) : null}
            <div className="section-header__actions">
              <button
                type="button"
                ref={(element) => {
                  openBrowserButtons.current.cli = element;
                }}
                data-action="install-openbrowser-cli"
                title="Requires Python 3.12+ and uv, pipx, or pip. Downloads the CLI and Chromium."
                onClick={() => installOpenBrowser("cli")}
                disabled={openBrowserView.install.cli.busy}
                aria-busy={openBrowserView.install.cli.busy || undefined}
              >
                {openBrowserView.install.cli.busy ? (
                  <BusyLabel>
                    {openBrowser.cli.installed ? "Reinstalling..." : "Installing..."}
                  </BusyLabel>
                ) : openBrowser.cli.installed ? (
                  "Reinstall CLI"
                ) : (
                  "Install CLI"
                )}
              </button>
              <label>
                MCP target
                <select
                  value={openBrowserTarget}
                  onChange={(event) => setOpenBrowserTarget(event.target.value)}
                >
                  <option value="claude">Claude project</option>
                  <option value="codex">Codex</option>
                  <option value="opencode">OpenCode</option>
                </select>
              </label>
              <button
                type="button"
                ref={(element) => {
                  openBrowserButtons.current.mcp = element;
                }}
                data-action="install-openbrowser-mcp"
                title="Adds uvx openbrowser-ai --mcp to the selected harness config."
                onClick={() => installOpenBrowser("mcp")}
                disabled={openBrowserView.install.mcp.busy}
                aria-busy={openBrowserView.install.mcp.busy || undefined}
              >
                {openBrowserView.install.mcp.busy ? (
                  <BusyLabel>Adding...</BusyLabel>
                ) : (
                  "Add MCP"
                )}
              </button>
              <button
                type="button"
                ref={(element) => {
                  openBrowserButtons.current.skills = element;
                }}
                data-action="install-openbrowser-skills"
                title="Runs npx skills add billy-enrizky/openbrowser-ai in the working directory."
                onClick={() => installOpenBrowser("skills")}
                disabled={openBrowserView.install.skills.busy}
                aria-busy={openBrowserView.install.skills.busy || undefined}
              >
                {openBrowserView.install.skills.busy ? (
                  <BusyLabel>Installing...</BusyLabel>
                ) : (
                  "Install skills"
                )}
              </button>
            </div>
            {OPEN_BROWSER_INSTALL_KINDS.map((kind) => {
              const view = openBrowserView.install[kind];
              if (view.failure) {
                return (
                  <div
                    key={kind}
                    className="session-error session-error--row"
                    role="alert"
                    data-openbrowser-error={kind}
                  >
                    <span>{transportDetailMessage(view.failure.message)}</span>
                    <button
                      type="button"
                      className="session-error__retry"
                      data-action={`retry-openbrowser-${kind}`}
                      onClick={() => retryInstallOpenBrowser(kind)}
                    >
                      Try again
                    </button>
                  </div>
                );
              }
              if (view.notice) {
                return (
                  <p
                    key={kind}
                    className="workspace__detail"
                    data-openbrowser-notice={kind}
                    role="status"
                  >
                    {view.notice.message}
                  </p>
                );
              }
              return null;
            })}
            <ul className="grant-list">
              {openBrowser.mcp.map((entry) => (
                <li key={entry.target}>
                  <span>
                    {entry.target === "claude_project"
                      ? "Claude project"
                      : entry.target === "claude_global"
                        ? "Claude global"
                        : entry.target === "codex"
                          ? "Codex"
                          : "OpenCode"}
                  </span>
                  <span className="tab-origin">
                    {entry.configured ? "Configured" : "Not configured"}
                  </span>
                </li>
              ))}
            </ul>
          </>
        ) : openBrowserView.ensure.message ? (
          <p
            className="workspace__detail"
            data-openbrowser-ensure
            role="alert"
          >
            {transportDetailMessage(openBrowserView.ensure.message)}
          </p>
        ) : (
          <LoadingLine>Checking OpenBrowser...</LoadingLine>
        )}
      </section>
      ) : null}
      {!chooseProjectView && workspaceSection === "browser" ? (
      <section className="browser-tabs" aria-labelledby="tabs-heading">
        <div className="section-header">
          <h2 id="tabs-heading">Browser tabs</h2>
          <div className="section-header__actions">
            <button
              type="button"
              data-action="new-tab"
              onClick={() => newTabNow()}
              disabled={newTabView.busy}
              aria-busy={newTabView.busy || undefined}
            >
              {newTabView.busy ? <BusyLabel>Opening...</BusyLabel> : "New tab"}
            </button>
            <button
              type="button"
              data-action="read-active-tab"
              onClick={() => readActivePage()}
              disabled={readActiveView.busy}
              aria-busy={readActiveView.busy || undefined}
            >
              {readActiveView.busy ? (
                <BusyLabel>Reading...</BusyLabel>
              ) : (
                "Read active page"
              )}
            </button>
            <button
              type="button"
              data-action="read-tabs"
              onClick={() => readTabsNow()}
              disabled={readTabsView.busy}
              aria-busy={readTabsView.busy || undefined}
            >
              {readTabsView.busy ? <BusyLabel>Reading...</BusyLabel> : "Read tabs"}
            </button>
          </div>
        </div>
        <TabActionError
          actionKey="new-tab"
          message={newTabView.error}
          onRetry={() => retryTabActionKey("new-tab")}
        />
        <TabActionError
          actionKey="read-active"
          message={readActiveView.error}
          onRetry={() => retryTabActionKey("read-active")}
        />
        <TabActionError
          actionKey="read-tabs"
          message={readTabsView.error}
          onRetry={() => retryTabActionKey("read-tabs")}
        />
        {browserError ? (
          <p className="workspace__error" role="alert">
            {transportDetailMessage(browserError)}
          </p>
        ) : null}
        {tabNotice ? (
          <p className="workspace__detail" role="status" data-tab-notice>
            {tabNotice}
          </p>
        ) : null}
        {grants.length > 0 ? (
          <ul className="grant-list">
            {grants.map((origin) => {
              const revokeKey = revokeOriginKey(origin);
              const revokeView = tabActionView(tabActions.state, revokeKey);
              return (
                <li key={origin}>
                  <span>{origin}</span>
                  <button
                    type="button"
                    data-action="revoke-grant"
                    data-origin={origin}
                    onClick={() => revoke(origin)}
                    disabled={revokeView.busy}
                    aria-busy={revokeView.busy || undefined}
                  >
                    {revokeView.busy ? <BusyLabel>Revoking...</BusyLabel> : "Revoke"}
                  </button>
                  <TabActionError
                    actionKey={revokeKey}
                    message={revokeView.error}
                    onRetry={() => retryTabActionKey(revokeKey)}
                  />
                </li>
              );
            })}
          </ul>
        ) : null}
        <div className="open-row">
          <label>
            URL or search
            <input
              name="openUrl"
              type="text"
              value={openUrlValue}
              onChange={(event) => {
                setOpenUrlValue(event.target.value);
                tabActions.clearFailure("open-url");
                tabActions.clearFailure("search-web");
              }}
              placeholder="https://example.com or search terms"
            />
          </label>
          <button
            type="button"
            data-action="open-url"
            onClick={() => openUrlNow()}
            disabled={!openUrlValue.trim() || openUrlView.busy}
            aria-busy={openUrlView.busy || undefined}
          >
            {openUrlView.busy ? <BusyLabel>Opening...</BusyLabel> : "Open URL"}
          </button>
          <button
            type="button"
            data-action="search-web"
            onClick={() => searchNow()}
            disabled={!openUrlValue.trim() || searchWebView.busy}
            aria-busy={searchWebView.busy || undefined}
          >
            {searchWebView.busy ? (
              <BusyLabel>Searching...</BusyLabel>
            ) : (
              "Search web"
            )}
          </button>
        </div>
        <TabActionError
          actionKey="open-url"
          message={openUrlView.error}
          onRetry={() => retryTabActionKey("open-url")}
        />
        <TabActionError
          actionKey="search-web"
          message={searchWebView.error}
          onRetry={() => retryTabActionKey("search-web")}
        />
        {lastAction ? (
          <>
            <div className="undo-bar" role="status">
              <span>{lastAction.label}</span>
              {isCloseAction(lastAction.kind) && !sessionsGranted ? (
                <span className="undo-note">Session restore is off. This reopens the URL.</span>
              ) : null}
              <button
                type="button"
                data-action="undo-tab-action"
                onClick={() => undoLast()}
                disabled={undoView.busy}
                aria-busy={undoView.busy || undefined}
              >
                {undoView.busy ? (
                  <BusyLabel>Undoing...</BusyLabel>
                ) : isCloseAction(lastAction.kind) && !sessionsGranted ? (
                  "Reopen last closed tab"
                ) : (
                  "Undo"
                )}
              </button>
              {isCloseAction(lastAction.kind) && !sessionsGranted ? (
                <button
                  type="button"
                  data-action="enable-session-undo"
                  onClick={() => enableSessions()}
                  disabled={enableSessionsView.busy}
                  aria-busy={enableSessionsView.busy || undefined}
                >
                  {enableSessionsView.busy ? (
                    <BusyLabel>Enabling...</BusyLabel>
                  ) : (
                    "Enable full undo"
                  )}
                </button>
              ) : null}
            </div>
            <TabActionError
              actionKey="undo"
              message={undoView.error}
              onRetry={() => retryTabActionKey("undo")}
            />
            <TabActionError
              actionKey="enable-sessions"
              message={enableSessionsView.error}
              onRetry={() => retryTabActionKey("enable-sessions")}
            />
          </>
        ) : null}
        {pendingCloseOrigin ? (
          <>
            <div className="undo-bar" role="alert">
              <span>Close all tabs from {pendingCloseOrigin}?</span>
              <button
                type="button"
                data-action="confirm-close-origin"
                onClick={() => closeOriginNow()}
                disabled={closeOriginView.busy}
                aria-busy={closeOriginView.busy || undefined}
              >
                {closeOriginView.busy ? (
                  <BusyLabel>Closing...</BusyLabel>
                ) : (
                  "Confirm close"
                )}
              </button>
              <button
                type="button"
                data-action="cancel-close-origin"
                onClick={() => setPendingCloseOrigin(null)}
                disabled={closeOriginView.busy}
              >
                Cancel
              </button>
            </div>
            <TabActionError
              actionKey="close-origin"
              message={closeOriginView.error}
              onRetry={() => retryTabActionKey("close-origin")}
            />
          </>
        ) : null}
        {tabListView.error ? (
          <div className="session-error tab-action-error" role="alert" data-tab-list-error>
            <span>{transportDetailMessage(tabListView.error)}</span>
            <button
              type="button"
              className="session-error__retry"
              data-action="retry-tab-list"
              onClick={() => void loadTabList()}
              disabled={tabListView.busy}
              aria-busy={tabListView.busy || undefined}
            >
              {tabListView.busy ? <BusyLabel>Loading...</BusyLabel> : "Try again"}
            </button>
          </div>
        ) : null}
        {tabListView.busy ? <LoadingLine>Loading tabs...</LoadingLine> : null}
        {tabListView.loaded && tabs.length === 0 && !tabListView.error ? (
          <p>No tabs found.</p>
        ) : null}
        {tabs.length > 0 ? (
          <div className="tab-select-bar">
            <label className="tab-select-bar__all">
              <input
                type="checkbox"
                data-action="select-all-tabs"
                checked={
                  visibleTabIds.length > 0 &&
                  visibleTabIds.every((id) => selectedTabs.includes(id))
                }
                onChange={(event) =>
                  setSelectedTabs(event.target.checked ? visibleTabIds : [])
                }
              />
              Select all
            </label>
            <input
              type="search"
              className="tab-filter"
              name="tabQuery"
              aria-label="Filter tabs"
              placeholder="Filter tabs"
              value={tabQuery}
              onChange={(event) => setTabQuery(event.target.value)}
            />
            {selectedTabs.length > 0 ? (
              <>
                <span className="tab-select-bar__count" role="status">
                  {countLabel(selectedTabs.length, "tab")} selected
                </span>
                {pendingCloseSelected ? null : (
                  <button
                    type="button"
                    data-action="close-selected"
                    onClick={() => setPendingCloseSelected(true)}
                  >
                    Close selected
                  </button>
                )}
                {tabGroupsAvailable && !pendingCloseSelected ? (
                  <button
                    type="button"
                    data-action="group-selected"
                    onClick={() => openGroupCreate(selectedTabs)}
                  >
                    Group selected
                  </button>
                ) : null}
              </>
            ) : null}
            {!tabGroupsAvailable ? (
              <button
                type="button"
                data-action="enable-groups"
                onClick={() => startTabAction({ kind: "enable-groups" })}
                disabled={enableGroupsView.busy}
                aria-busy={enableGroupsView.busy || undefined}
              >
                {enableGroupsView.busy ? (
                  <BusyLabel>Enabling...</BusyLabel>
                ) : (
                  "Enable groups"
                )}
              </button>
            ) : null}
          </div>
        ) : null}
        <TabActionError
          actionKey="enable-groups"
          message={enableGroupsView.error}
          onRetry={() => retryTabActionKey("enable-groups")}
        />
        {pendingCloseSelected ? (
          <>
            <div className="undo-bar" role="alert">
              <span>
                {tabClosePreview(tabs.filter((tab) => selectedTabs.includes(tab.id)))}
              </span>
              <button
                type="button"
                data-action="confirm-close-selected"
                onClick={() => confirmCloseSelected()}
                disabled={closeSelectedView.busy}
                aria-busy={closeSelectedView.busy || undefined}
              >
                {closeSelectedView.busy ? (
                  <BusyLabel>Closing...</BusyLabel>
                ) : (
                  "Confirm close"
                )}
              </button>
              <button
                type="button"
                data-action="cancel-close-selected"
                onClick={() => setPendingCloseSelected(false)}
                disabled={closeSelectedView.busy}
              >
                Cancel
              </button>
            </div>
            <TabActionError
              actionKey="close-selected"
              message={closeSelectedView.error}
              onRetry={() => retryTabActionKey("close-selected")}
            />
          </>
        ) : null}
        {pendingGroupCreate ? (
          <>
            <div
              className="tab-edit tab-group-create"
              role="group"
              aria-label="New group"
            >
              <input
                name="groupName"
                type="text"
                aria-label="Group name"
                value={pendingGroupCreate.name}
                onChange={(event) => {
                  setPendingGroupCreate({
                    ...pendingGroupCreate,
                    name: event.target.value,
                  });
                  tabActions.clearFailure("group-selected");
                }}
                onKeyDown={(event) => {
                  if (event.key === "Enter") {
                    event.preventDefault();
                    confirmGroupCreate();
                  } else if (event.key === "Escape") {
                    setPendingGroupCreate(null);
                  }
                }}
              />
              <select
                name="groupColor"
                aria-label="Group color"
                value={pendingGroupCreate.color}
                onChange={(event) =>
                  setPendingGroupCreate({
                    ...pendingGroupCreate,
                    color: event.target.value as TabGroupColor,
                  })
                }
              >
                {TAB_GROUP_COLORS.map((color) => (
                  <option key={color} value={color}>
                    {color}
                  </option>
                ))}
              </select>
              <button
                type="button"
                data-action="confirm-group-create"
                onClick={() => confirmGroupCreate()}
                disabled={
                  groupSelectedView.busy ||
                  groupNameError(pendingGroupCreate.name) !== null
                }
                aria-busy={groupSelectedView.busy || undefined}
              >
                {groupSelectedView.busy ? (
                  <BusyLabel>Grouping...</BusyLabel>
                ) : (
                  "Group tabs"
                )}
              </button>
              <button
                type="button"
                data-action="cancel-group-create"
                onClick={() => setPendingGroupCreate(null)}
                disabled={groupSelectedView.busy}
              >
                Cancel
              </button>
            </div>
            <TabActionError
              actionKey="group-selected"
              message={groupSelectedView.error}
              onRetry={() => retryTabActionKey("group-selected")}
            />
          </>
        ) : null}
        {pendingCloseGroup
          ? (() => {
              const group = tabGroups.find(
                (entry) => entry.id === pendingCloseGroup.groupId,
              );
              if (!group) return null;
              const members = tabs.filter((tab) => tab.groupId === group.id);
              const closeView = tabActionView(tabActions.state, tabGroupKey(group.id));
              const names = members
                .slice(0, 3)
                .map((tab) => tab.title || tab.url || "Untitled");
              const rest = members.length - names.length;
              return (
                <div className="undo-bar" role="alert">
                  <span>
                    Close {countLabel(members.length, "tab")} in {tabGroupTitle(group)}:{" "}
                    {names.join(", ")}
                    {rest > 0 ? `, and ${rest} more` : ""}
                  </span>
                  <button
                    type="button"
                    data-action="confirm-close-group"
                    onClick={() => confirmCloseGroup()}
                    disabled={closeView.busy}
                    aria-busy={closeView.busy || undefined}
                  >
                    {closeView.busy ? <BusyLabel>Closing...</BusyLabel> : "Confirm close"}
                  </button>
                  <button
                    type="button"
                    data-action="cancel-close-group"
                    onClick={() => setPendingCloseGroup(null)}
                    disabled={closeView.busy}
                  >
                    Cancel
                  </button>
                </div>
              );
            })()
          : null}
        {tabs.length > 0 && tabSections.length === 0 ? <p>No tabs match.</p> : null}
        {tabSections.map((section) =>
          section.kind === "group"
            ? (() => {
                const groupView = tabActionView(
                  tabActions.state,
                  tabGroupKey(section.group.id),
                );
                const groupBusy = groupView.busy;
                return (
                  <section
                    key={section.key}
                    className="tab-group"
                    data-tab-group-id={section.group.id}
                  >
                    <div className="tab-group__header">
                      <span
                        className="tab-group__color"
                        style={{ backgroundColor: TAB_GROUP_COLOR_HEX[section.group.color] }}
                        aria-hidden="true"
                      />
                      {pendingGroupRename?.groupId === section.group.id ? (
                        <div className="tab-edit">
                          <input
                            name="renameGroup"
                            type="text"
                            aria-label="Group name"
                            value={pendingGroupRename.value}
                            onChange={(event) => {
                              setPendingGroupRename({
                                groupId: section.group.id,
                                value: event.target.value,
                              });
                              tabActions.clearFailure(tabGroupKey(section.group.id));
                            }}
                            onKeyDown={(event) => {
                              if (event.key === "Enter") {
                                event.preventDefault();
                                confirmGroupRename(section.group);
                              } else if (event.key === "Escape") {
                                setPendingGroupRename(null);
                              }
                            }}
                          />
                          <button
                            type="button"
                            data-action="confirm-group-rename"
                            onClick={() => confirmGroupRename(section.group)}
                            disabled={
                              groupBusy ||
                              groupNameError(pendingGroupRename.value) !== null
                            }
                            aria-busy={groupBusy || undefined}
                          >
                            {groupBusy ? <BusyLabel>Saving...</BusyLabel> : "Save"}
                          </button>
                          <button
                            type="button"
                            data-action="cancel-group-rename"
                            onClick={() => setPendingGroupRename(null)}
                            disabled={groupBusy}
                          >
                            Cancel
                          </button>
                        </div>
                      ) : (
                        <>
                          <span className="tab-group__title">
                            {tabGroupTitle(section.group)}
                          </span>
                          <span className="tab-group__count">
                            {countLabel(section.tabs.length, "tab")}
                          </span>
                          <button
                            type="button"
                            data-action="toggle-group-collapsed"
                            onClick={() => toggleGroupCollapsed(section.group)}
                            disabled={groupBusy}
                            aria-busy={groupBusy || undefined}
                            aria-expanded={!section.group.collapsed}
                          >
                            {groupBusy ? (
                              <Spinner />
                            ) : section.group.collapsed ? (
                              "Expand"
                            ) : (
                              "Collapse"
                            )}
                          </button>
                          <select
                            data-action="group-color"
                            aria-label={`Color for ${tabGroupTitle(section.group)}`}
                            value={section.group.color}
                            disabled={groupBusy}
                            onChange={(event) =>
                              setGroupColor(
                                section.group,
                                event.target.value as TabGroupColor,
                              )
                            }
                          >
                            {TAB_GROUP_COLORS.map((color) => (
                              <option key={color} value={color}>
                                {color}
                              </option>
                            ))}
                          </select>
                          <select
                            data-action="group-more"
                            aria-label={`Actions for ${tabGroupTitle(section.group)}`}
                            defaultValue=""
                            disabled={groupBusy}
                            onChange={(event) => {
                              const action = event.target.value;
                              event.target.value = "";
                              runGroupAction(section.group, action);
                            }}
                          >
                            <option value="" disabled>
                              More
                            </option>
                            <option value="rename">Rename group</option>
                            <option value="ungroup">Ungroup tabs</option>
                            <option value="close">Close group</option>
                          </select>
                          {groupBusy ? <Spinner label="Working on group" /> : null}
                        </>
                      )}
                    </div>
                    <TabActionError
                      actionKey={tabGroupKey(section.group.id)}
                      message={groupView.error}
                      onRetry={() => retryTabActionKey(tabGroupKey(section.group.id))}
                    />
                    {section.collapsed ? null : (
                      <ul className="tab-list">
                        {section.tabs.map((tab) => renderTabRow(tab))}
                      </ul>
                    )}
                  </section>
                );
              })()
            : (
                <div key={section.key} className="tab-window-group">
                  {tabWindows.length > 1 && section.windowId !== null ? (
                    <p className="tab-window-label" role="heading" aria-level={3}>
                      Window {windowNumber(tabWindows, section.windowId)}
                    </p>
                  ) : null}
                  <ul className="tab-list">
                    {section.tabs.map((tab) => renderTabRow(tab))}
                  </ul>
                </div>
              ),
        )}
        {snapshot ? (
          <article className="snapshot">
            <h3>{snapshot.title || snapshot.origin}</h3>
            <span className="snapshot__origin">{snapshot.origin}</span>
            <p className="snapshot__trust">Untrusted page content</p>
            {snapshot.injection_signals.length > 0 ? (
              <p className="snapshot__warning" role="note">
                Possible prompt injection: {snapshot.injection_signals.join(", ")}
              </p>
            ) : null}
            <pre>{snapshot.text}</pre>
          </article>
        ) : null}
      </section>
      ) : null}
      {!minimalShell && !firstRunLanding && workspaceSection === "threads" ? (
      <section className="transcript" aria-labelledby="transcript-heading" aria-live="polite">
        <h2 id="transcript-heading" className="sr-only">Transcript</h2>
        {findOpen ? (
          <div className="find-bar" data-find>
            <input
              type="search"
              name="findQuery"
              aria-label="Find in transcript"
              value={findQuery}
              onChange={(event) => setFindQuery(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Escape") {
                  setFindOpen(false);
                  setFindQuery("");
                }
              }}
            />
            <span>
              {findQuery
                ? `${messages.filter((message) => message.text.toLowerCase().includes(findQuery.toLowerCase())).length} match(es)`
                : "Type to filter"}
            </span>
            <button
              type="button"
              data-action="close-find"
              onClick={() => {
                setFindOpen(false);
                setFindQuery("");
              }}
            >
              Close
            </button>
          </div>
        ) : null}
        {transcriptView.opening ? (
          <LoadingLine>Opening thread...</LoadingLine>
        ) : transcriptView.loading && messages.length === 0 && !live && !turnRunning ? (
          <LoadingLine>Loading messages...</LoadingLine>
        ) : null}
        {transcriptItems.map((item) => {
          if (item.kind === "tool-group") {
            const expanded =
              findQuery !== "" ||
              (toolGroupOverrides[item.group.key] ?? toolGroupsExpanded);
            return (
              <ToolGroupRow
                key={`tool-group:${item.group.key}`}
                group={item.group}
                expanded={expanded}
                onToggle={() => toggleToolGroup(item.group.key)}
              />
            );
          }
          if (item.kind === "message") {
            return (
              <TranscriptMessage
                key={`message:${item.message.id}`}
                message={item.message}
                workedFor={workedForTurn(messages, item.message)}
                onUsePrompt={usePromptFromMessage}
                onOpenUrl={(url) => openUrlFromMessage(item.message.id, url)}
                onReply={startReply}
              />
            );
          }
          return (
            <SubagentRun
              key={`run:${item.run.turn}`}
              run={item.run}
              nowMs={turnClock}
              selectedKey={
                selectedSubagent ? subagentKey(selectedSubagent) : null
              }
              onOpen={(subagent) => setSelectedSubagent(subagent)}
            />
          );
        })}
        {liveReasoning ? (
          <ReasoningRow
            key="live-reasoning"
            text={liveReasoning}
            live
            anchorKey="live-reasoning"
          />
        ) : null}
        {live ? (
          <article
            className="transcript__message transcript__message--assistant transcript__message--live"
            data-role="assistant"
            data-live="true"
            data-anchor-key="live"
          >
            <div className="transcript__assistant-head">
              <span className="transcript__worked transcript__worked--live">
                <Spinner />
                {workingDuration ? `Working for ${workingDuration}` : "Working"}
              </span>
            </div>
            <h3 className="sr-only">Assistant</h3>
            <MessageBody text={live} role="assistant" live />
          </article>
        ) : turnRunning ? (
          <div
            className="transcript__working loading-line"
            data-working
            data-anchor-key="working"
            role="status"
            aria-busy="true"
          >
            <Spinner />
            {workingDuration ? `Working for ${workingDuration}` : "Working..."}
          </div>
        ) : null}
        {changeStats.files > 0 ? (
          <section className="change-summary" data-change-summary data-anchor-key="change-summary">
            <div className="change-summary__stat">
              <strong>{countLabel(changeStats.files, "changed file")}</strong>
              <span className="diff-add">+{changeStats.additions}</span>
              <span className="diff-del">-{changeStats.deletions}</span>
            </div>
            <button
              type="button"
              data-action="open-diff"
              onClick={() => openRightPanel("changes")}
            >
              Open diff
            </button>
          </section>
        ) : null}
        {tabActivity.length > 0 ? (
          <section
            className="tab-activity"
            data-tab-activity
            aria-label="Browser tabs opened"
            data-anchor-key="tab-activity"
          >
            <div className="tab-activity__head">
              <h3>Browser tabs</h3>
              <button
                type="button"
                className="tab-activity__clear"
                data-action="clear-tab-activity"
                onClick={clearTabActivity}
              >
                Clear
              </button>
            </div>
            <ul className="tab-activity__list">
              {tabActivity.map((entry) => {
                const switchKey = activityTabKey(entry.tabId);
                const switchView = tabActionView(tabActions.state, switchKey);
                return (
                  <li
                    key={`${entry.actionId}:${entry.tabId}`}
                    className="tab-activity__row"
                    data-tab-activity-row
                    data-tab-activity-state={entry.state}
                  >
                    <GlobeIcon aria-hidden width={13} height={13} className="tab-activity__icon" />
                    <span className="tab-activity__title">{tabActivityLabel(entry)}</span>
                    <span className="tab-activity__origin">{entry.origin || entry.url || "New tab"}</span>
                    <span
                      className="tab-activity__status"
                      data-tab-activity-status
                      aria-busy={entry.state === "loading" || undefined}
                    >
                      {entry.state === "loading" ? <Spinner /> : null}
                      {tabActivityStatusLabel(entry.state)}
                    </span>
                    <button
                      type="button"
                      className="tab-activity__switch"
                      data-action="switch-activity-tab"
                      disabled={entry.state === "closed" || switchView.busy}
                      aria-busy={switchView.busy || undefined}
                      onClick={() => switchToActivityTab(entry)}
                    >
                      {switchView.busy ? (
                        <BusyLabel>Switching...</BusyLabel>
                      ) : (
                        "Switch"
                      )}
                    </button>
                    <TabActionError
                      actionKey={switchKey}
                      message={switchView.error}
                      onRetry={() => retryTabActionKey(switchKey)}
                    />
                  </li>
                );
              })}
            </ul>
          </section>
        ) : null}
      </section>
      ) : null}
      {!minimalShell && !firstRunLanding && workspaceSection === "threads" ? (
        <>
      {handoff ? (
        <section className="handoff" aria-label="Handoff preview" data-handoff>
          <div className="section-header">
            <h2>Handoff preview</h2>
          </div>
          <p className="workspace__detail">
            {handoff.unseen} unseen turn(s) will be sent to {thread?.provider ?? "the harness"}.
          </p>
          <pre>{handoff.payload}</pre>
          <div className="section-header__actions">
            <button
              type="button"
              data-action="handoff-send"
              onClick={() => void deliverHandoff(false)}
            >
              Send with handoff
            </button>
            <button
              type="button"
              data-action="handoff-skip"
              onClick={() => void deliverHandoff(true)}
            >
              Send without handoff
            </button>
            <button
              type="button"
              data-action="handoff-cancel"
              onClick={() => composerSend.cancelHandoff()}
            >
              Cancel
            </button>
          </div>
        </section>
      ) : null}
      {thread ? (
        <section
          className="queue"
          aria-labelledby="queue-heading"
          data-queue
          data-empty={queue.length === 0 ? "true" : "false"}
        >
          <div className="section-header">
            <h2 id="queue-heading">
              Queue{queue.length > 0 ? ` (${queue.length})` : ""}
            </h2>
            {queue.length > 0 ? (
              <button
                type="button"
                data-action="clear-queue"
                onClick={() => void clearQueue()}
                disabled={queuePage.busy}
                aria-busy={(queuePage.action === "clear") || undefined}
              >
                {queuePage.action === "clear" ? (
                  <BusyLabel>Clearing...</BusyLabel>
                ) : (
                  "Clear queue"
                )}
              </button>
            ) : null}
          </div>
          {queuePage.error ? (
            <div
              className="session-error queue__error"
              role="alert"
              data-queue-page-error
            >
              <span>{transportDetailMessage(queuePage.error)}</span>
              <button
                type="button"
                className="session-error__retry"
                data-action="retry-queue-action"
                data-queue-retry={QUEUE_PAGE_KEY}
                onClick={() => retryQueueAction(QUEUE_PAGE_KEY)}
              >
                Try again
              </button>
            </div>
          ) : null}
          {queue.length === 0 ? (
            <p className="workspace__detail">No queued follow-ups.</p>
          ) : (
            <ul className="grant-list queue-list">
              {queue.map((entry) => {
                const editing = editingQueueId === entry.id;
                const quote = replyQuoteOf(entry.text);
                const queueBody = splitTabContexts(quote?.rest ?? entry.text).text;
                const row = queueActionRow(queueActions.state, queueEntryKey(entry.id));
                const saving = row.action === "edit";
                const removing = row.action === "delete";
                return (
                  <li key={entry.id} data-queue-id={entry.id}>
                    {editing ? (
                      <div className="queue-edit">
                        {quote ? (
                          <ReplyQuoteChip quote={quote} className="reply-quote--queue" />
                        ) : null}
                        <div className="queue-edit-row">
                          <input
                            type="text"
                            className="queue-edit-input"
                            data-queue-edit-input
                            aria-label="Edit queued follow-up"
                            value={editingQueueText}
                            onChange={(event) => setEditingQueueText(event.target.value)}
                            onKeyDown={(event) => {
                              if (event.key === "Enter") {
                                event.preventDefault();
                                if (
                                  canSaveQueuedEdit(
                                    editingQueueText,
                                    queueBody,
                                    row.busy,
                                  )
                                ) {
                                  void saveQueuedEdit(entry);
                                }
                              } else if (event.key === "Escape") {
                                event.preventDefault();
                                setEditingQueueId(null);
                                setEditingQueueText("");
                              }
                            }}
                          />
                          <div className="queue-actions">
                            <button
                              type="button"
                              data-action="save-queued-edit"
                              disabled={
                                !canSaveQueuedEdit(
                                  editingQueueText,
                                  queueBody,
                                  row.busy,
                                )
                              }
                              onClick={() => void saveQueuedEdit(entry)}
                              aria-busy={saving || undefined}
                            >
                              {saving ? <BusyLabel>Saving...</BusyLabel> : "Save"}
                            </button>
                            <button
                              type="button"
                              data-action="cancel-queued-edit"
                              disabled={row.busy}
                              onClick={() => {
                                setEditingQueueId(null);
                                setEditingQueueText("");
                              }}
                            >
                              Cancel
                            </button>
                          </div>
                        </div>
                      </div>
                    ) : (
                      <>
                        <div className="queue-text">
                          {quote ? (
                            <ReplyQuoteChip quote={quote} className="reply-quote--queue" />
                          ) : null}
                          <span className="queue-text__body">{queueBody}</span>
                        </div>
                        <div className="queue-actions">
                          <button
                            type="button"
                            data-action="edit-queued"
                            disabled={row.busy}
                            onClick={() => {
                              setEditingQueueId(entry.id);
                              setEditingQueueText(queueBody);
                            }}
                          >
                            Edit
                          </button>
                          <button
                            type="button"
                            data-action="delete-queued"
                            onClick={() => void deleteQueued(entry.id)}
                            disabled={row.busy}
                            aria-busy={removing || undefined}
                          >
                            {removing ? <BusyLabel>Removing...</BusyLabel> : "Remove"}
                          </button>
                        </div>
                      </>
                    )}
                    {row.error ? (
                      <div
                        className="session-error queue__error"
                        role="alert"
                        data-queue-action-error={entry.id}
                      >
                        <span>{transportDetailMessage(row.error)}</span>
                        <button
                          type="button"
                          className="session-error__retry"
                          data-action="retry-queue-action"
                          data-queue-retry={queueEntryKey(entry.id)}
                          onClick={() => retryQueueAction(queueEntryKey(entry.id))}
                        >
                          Try again
                        </button>
                      </div>
                    ) : null}
                  </li>
                );
              })}
            </ul>
          )}
        </section>
      ) : null}
        </>
      ) : null}
      {!minimalShell && !firstRunLanding && workspaceSection === "threads" ? (
        <details className="quick-commands" data-quick-commands>
          <summary>
            <ChevronRightIcon aria-hidden width={12} height={12} className="disclosure-chevron" />
            <span className="quick-commands__summary-row">
              <span>Quick commands</span>
              <span className="quick-commands__summary">
                {quickCommands.length === 0
                  ? "None saved"
                  : countLabel(quickCommands.length, "command")}
              </span>
            </span>
          </summary>
          <div className="quick-commands__body">
            <div className="open-row">
              <label>
                Label
                <input
                  name="quickLabel"
                  type="text"
                  value={quickLabel}
                  onChange={(event) => setQuickLabel(event.target.value)}
                />
              </label>
              <label>
                Command
                <input
                  name="quickCommand"
                  type="text"
                  value={quickCommand}
                  onChange={(event) => setQuickCommand(event.target.value)}
                />
              </label>
              <button
                type="button"
                data-action="add-quick-command"
                onClick={addQuickCommand}
                disabled={!quickLabel.trim() || !quickCommand.trim()}
              >
                Add
              </button>
            </div>
            {quickCommands.length === 0 ? (
              <p className="workspace__detail">No quick commands saved.</p>
            ) : (
              <ul className="grant-list">
                {quickCommands.map((entry) => {
                  const quickView = quickCommandRow(quickCommandActions.state, entry.id);
                  return (
                    <li key={entry.id} data-command-id={entry.id} className="quick-command-row">
                      <div className="quick-command-row__head">
                        <span>{entry.label}</span>
                        <span className="tab-origin">{entry.command}</span>
                        <button
                          type="button"
                          data-action="run-quick-command"
                          onClick={() => void runQuickCommand(entry)}
                          disabled={quickView.busy}
                          aria-busy={quickView.busy || undefined}
                        >
                          {quickView.busy ? <BusyLabel>Running...</BusyLabel> : "Run"}
                        </button>
                        <button
                          type="button"
                          data-action="delete-quick-command"
                          onClick={() => deleteQuickCommand(entry.id)}
                        >
                          Delete
                        </button>
                      </div>
                      {quickView.failure ? (
                        <div
                          className="session-error"
                          role="alert"
                          data-quick-command-error={entry.id}
                        >
                          <span>{transportDetailMessage(quickView.failure.message)}</span>
                          <button
                            type="button"
                            className="session-error__retry"
                            data-action="retry-quick-command"
                            onClick={() => void runQuickCommand(entry)}
                          >
                            Try again
                          </button>
                        </div>
                      ) : null}
                    </li>
                  );
                })}
              </ul>
            )}
          </div>
        </details>
      ) : null}
      {chooseProjectView || helperVisible || workspaceSection !== "threads" || (minimalShell && !firstRunReady) ? null : (
      <section
        className="composer"
        aria-labelledby="composer-heading"
        data-drag-active={composerDragActive ? "true" : undefined}
        onDragEnter={handleComposerDragEnter}
        onDragOver={handleComposerDragOver}
        onDragLeave={handleComposerDragLeave}
        onDrop={handleComposerDrop}
      >
        <h2 id="composer-heading">New turn</h2>
        <span className="sr-only" role="status" aria-live="polite" data-reply-status>
          {replyAnnouncement}
        </span>
        <div
          className="transcript__follow"
          data-transcript-follow
          data-following={followState.following ? "true" : "false"}
        >
          {needsYou && needsYouOffscreen ? (
            <button
              type="button"
              className="transcript__follow-button"
              data-action="needs-you"
              data-needs-you={needsYou.kind}
              title={needsYou.summary}
              onMouseDown={(event) => event.preventDefault()}
              onClick={() => jumpToNeedsYou(needsYou)}
            >
              <ArrowTopRightIcon aria-hidden width={12} height={12} />
              <span>Needs you</span>
              <span className="transcript__follow-summary">
                {needsYou.summary}
              </span>
            </button>
          ) : null}
          {showScrollToEnd(followState) ? (
            <button
              type="button"
              className="transcript__follow-button"
              data-action="scroll-to-end"
              onMouseDown={(event) => event.preventDefault()}
              onClick={() => {
                applyFollow({ type: "jump-to-latest" });
                const reducedMotion =
                  typeof window.matchMedia === "function" &&
                  window.matchMedia("(prefers-reduced-motion: reduce)").matches;
                scrollToTranscriptEnd(followScrollBehavior(reducedMotion));
              }}
            >
              <ArrowDownIcon aria-hidden width={12} height={12} />
              <span>Scroll to end</span>
              {followSummary(turnRunning, queue.length) ? (
                <span className="transcript__follow-summary">
                  {turnRunning && queue.length === 0 ? <Spinner /> : null}
                  {followSummary(turnRunning, queue.length)}
                </span>
              ) : null}
            </button>
          ) : null}
        </div>
        <div className="composer__inner">
          {authNotice ? (
            <div
              className="composer__auth-banner"
              role="status"
              data-auth-banner={authNotice.kind}
            >
              <ExclamationTriangleIcon aria-hidden width={14} height={14} />
              <span className="composer__auth-message">{authNotice.message}</span>
              <button
                type="button"
                data-action="auth-banner-action"
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => resolveAuthNotice(authNotice)}
              >
                {authNotice.actionLabel}
              </button>
            </div>
          ) : null}
          {goalBanner ? (
            <GoalBanner
              model={goalBanner}
              busy={goalRow?.busy ?? false}
              busyAction={goalRow?.action ?? null}
              error={
                goalMenuOpen || !goalRow?.error
                  ? null
                  : transportDetailMessage(goalRow.error)
              }
              onRetry={retryGoalAction}
              onPause={() => runGoalAction("pause", false)}
              onResume={() => runGoalAction("resume", false)}
              onClear={() => runGoalAction("clear", false)}
            />
          ) : goalRow?.error && !goalMenuOpen ? (
            <GoalActionError
              error={transportDetailMessage(goalRow.error)}
              onRetry={retryGoalAction}
            />
          ) : null}
          {retryFirst && !turnRunning ? (
            <div className="composer__retry" role="alert">
              <ExclamationTriangleIcon
                aria-hidden
                width={14}
                height={14}
                className="composer__retry-icon"
              />
              <span className="composer__retry-text">
                {retryFirst.error_preview ?? retryFirst.phase}
              </span>
              <button
                type="button"
                data-action="retry-turn"
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => void retryTurn(retryFirst.turn)}
                disabled={retryView.busy}
                aria-busy={retryView.busy || undefined}
              >
                {retryView.busy ? (
                  <BusyLabel>Retrying...</BusyLabel>
                ) : (
                  `Retry turn ${retryFirst.turn}`
                )}
              </button>
            </div>
          ) : null}
          {turnRunning ? (
            <div className="composer__turn-actions">
              <button
                type="button"
                data-action="steer"
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => void steerRunning()}
                disabled={!prompt.trim() || steerView.busy}
                aria-busy={steerView.busy || undefined}
              >
                {steerView.busy ? (
                  <BusyLabel>Steering...</BusyLabel>
                ) : (
                  "Steer running turn"
                )}
              </button>
              <button
                type="button"
                data-action="interrupt"
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => void interruptRunning()}
                disabled={interruptView.busy}
                aria-busy={interruptView.busy || undefined}
              >
                {interruptView.busy ? (
                  <BusyLabel>Stopping...</BusyLabel>
                ) : (
                  "Interrupt"
                )}
              </button>
            </div>
          ) : null}
          {thread ? (
            <WorkerDock
              key={thread.id}
              subagents={subagents}
              threadId={thread.id}
              nowMs={turnClock}
              selectedKey={selectedSubagent ? subagentKey(selectedSubagent) : null}
              onOpen={(subagent) => setSelectedSubagent(subagent)}
            />
          ) : null}
          {steerView.error ? (
            <TurnControlError
              control="steer"
              message={steerView.error}
              onRetry={() => retryTurnControlAction("steer")}
            />
          ) : null}
          {interruptView.error ? (
            <TurnControlError
              control="interrupt"
              message={interruptView.error}
              onRetry={() => retryTurnControlAction("interrupt")}
            />
          ) : null}
          {retryView.error ? (
            <TurnControlError
              control="retry"
              message={retryView.error}
              onRetry={() => retryTurnControlAction("retry")}
            />
          ) : null}
          {permissionView.error ? (
            <TurnControlError
              control="permission"
              message={permissionView.error}
              onRetry={() => retryTurnControlAction("permission")}
            />
          ) : null}
          {sendView.error ? (
            <div className="composer__retry" role="alert" data-composer-send-error>
              <ExclamationTriangleIcon
                aria-hidden
                width={14}
                height={14}
                className="composer__retry-icon"
              />
              <span
                className="composer__retry-text"
                title={transportDetailMessage(sendView.error)}
              >
                {transportDetailMessage(sendView.error)}
              </span>
              <button
                type="button"
                data-action="retry-composer-send"
                onMouseDown={(event) => event.preventDefault()}
                onClick={retryComposerSendAction}
              >
                Try again
              </button>
            </div>
          ) : null}
          {voice.error ? (
            <div className="composer__retry" role="alert" data-voice-error>
              <ExclamationTriangleIcon
                aria-hidden
                width={14}
                height={14}
                className="composer__retry-icon"
              />
              <span className="composer__retry-text" title={voice.error}>
                {voice.error}
                {voice.hint ? ` ${voice.hint}` : ""}
              </span>
              <button
                type="button"
                data-action="retry-dictate"
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => retryDictation()}
              >
                Try again
              </button>
              <button
                type="button"
                data-action="cancel-dictate"
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => cancelDictation()}
              >
                Cancel
              </button>
            </div>
          ) : null}
          <div className="composer__card" data-composer-card>
            {composerDragActive ? (
              <p className="composer__drop-hint" data-drop-hint role="status">
                Drop files to attach
              </p>
            ) : null}
            {replyTarget ? (
              <ReplyStrip
                target={replyTarget}
                available={replyAvailable}
                onReveal={revealReplyTarget}
                onCancel={cancelReply}
              />
            ) : null}
            {attachments.length > 0 ? (
              <ul className="composer__attachments" data-attachments aria-label="Attachments">
                {attachments.map((attachment) => (
                  <li
                    key={attachment.path}
                    className="composer__attachment"
                    data-attachment={attachment.kind}
                    title={attachment.path}
                  >
                    {attachment.kind === "image" ? (
                      <ImageIcon aria-hidden width={12} height={12} />
                    ) : (
                      <FileTextIcon aria-hidden width={12} height={12} />
                    )}
                    <span className="composer__attachment-name">{attachment.name}</span>
                    <button
                      type="button"
                      className="composer__attachment-remove"
                      data-action="remove-attachment"
                      aria-label={`Remove ${attachment.name}`}
                      onMouseDown={(event) => event.preventDefault()}
                      onClick={() => removeAttachment(attachment.path)}
                    >
                      <Cross2Icon aria-hidden width={10} height={10} />
                    </button>
                  </li>
                ))}
              </ul>
            ) : null}
            {attachView.error ? (
              <div
                className="session-error composer__attach-error"
                role="alert"
                data-attachment-error
              >
                <span>{transportDetailMessage(attachView.error)}</span>
                <button
                  type="button"
                  className="session-error__retry"
                  data-action="retry-attach"
                  onMouseDown={(event) => event.preventDefault()}
                  onClick={retryStageAttachments}
                >
                  Try again
                </button>
              </div>
            ) : null}
            <label className="composer__prompt">
              <span className="sr-only">Prompt</span>
              <div
                className="composer__field"
                data-composer-input
                data-expanded={composerExpanded ? "true" : "false"}
              >
                <textarea
                  ref={promptRef}
                  name="prompt"
                  rows={composerFieldRows(composerExpanded, prompt)}
                  readOnly={sendView.busy}
                  value={prompt}
                  placeholder="Ask anything, @ tabs or files, $ skills, / commands"
                  onFocus={() => setComposerExpanded(true)}
                  onClick={(event) => {
                    setComposerExpanded(true);
                    setPromptCursor(event.currentTarget.selectionStart ?? prompt.length);
                  }}
                  onSelect={(event) => {
                    setPromptCursor(event.currentTarget.selectionStart ?? prompt.length);
                  }}
                  onKeyUp={(event) => {
                    setPromptCursor(event.currentTarget.selectionStart ?? prompt.length);
                  }}
                  onBlur={() => {
                    if (!prompt.trim() && attachments.length === 0) setComposerExpanded(false);
                  }}
                  onChange={(event) => {
                    const text = event.target.value;
                    setPrompt(text);
                    composerSend.promptEdited();
                    setPromptCursor(event.target.selectionStart ?? text.length);
                    saveDraft(composerDraftKey(), text);
                  }}
                  onKeyDown={(event) => {
                    if (event.key === "Escape" && replyTarget) {
                      event.preventDefault();
                      cancelReply();
                      return;
                    }
                    if (
                      event.shiftKey &&
                      (event.key === "ArrowUp" || event.key === "ArrowDown") &&
                      !event.altKey &&
                      !event.ctrlKey &&
                      !event.metaKey &&
                      !event.defaultPrevented &&
                      !event.nativeEvent.isComposing &&
                      event.keyCode !== 229 &&
                      !mentionOpen &&
                      !skillMentionOpen &&
                      slashMatches.length === 0 &&
                      effortSupported
                    ) {
                      const step = stepComposerEffort(
                        efforts,
                        effort,
                        event.key === "ArrowUp" ? 1 : -1,
                      );
                      if (step.handled) {
                        event.preventDefault();
                        event.stopPropagation();
                        if (step.next) changeEffort(step.next);
                        return;
                      }
                    }
                    if (mentionOpen && mentionOptions.length > 0) {
                      if (event.key === "ArrowDown") {
                        event.preventDefault();
                        setMentionIndex((index) => (index + 1) % mentionOptions.length);
                        return;
                      }
                      if (event.key === "ArrowUp") {
                        event.preventDefault();
                        setMentionIndex(
                          (index) => (index - 1 + mentionOptions.length) % mentionOptions.length,
                        );
                        return;
                      }
                      if (event.key === "Enter" || event.key === "Tab") {
                        const target = mentionOptions[mentionActiveIndex];
                        if (target) {
                          event.preventDefault();
                          if (target.kind === "tab") void insertTabMention(target.tab);
                          else insertMention(target.path);
                          return;
                        }
                      }
                      if (event.key === "Escape" && activeMention) {
                        event.preventDefault();
                        setMentionDismissedAt(activeMention.start);
                        return;
                      }
                    } else if (mentionOpen && event.key === "Escape" && activeMention) {
                      event.preventDefault();
                      setMentionDismissedAt(activeMention.start);
                      return;
                    }
                    if (skillMentionOpen && skillMentionOptions.length > 0) {
                      if (event.key === "ArrowDown") {
                        event.preventDefault();
                        setSkillMentionIndex(
                          (index) => (index + 1) % skillMentionOptions.length,
                        );
                        return;
                      }
                      if (event.key === "ArrowUp") {
                        event.preventDefault();
                        setSkillMentionIndex(
                          (index) =>
                            (index - 1 + skillMentionOptions.length) %
                            skillMentionOptions.length,
                        );
                        return;
                      }
                      if (event.key === "Enter" || event.key === "Tab") {
                        const target = skillMentionOptions[skillMentionActiveIndex];
                        if (target) {
                          event.preventDefault();
                          insertSkillMention(target.name);
                          return;
                        }
                      }
                      if (event.key === "Escape" && activeSkillMentionToken) {
                        event.preventDefault();
                        setSkillMentionDismissedAt(activeSkillMentionToken.start);
                        return;
                      }
                    } else if (
                      skillMentionOpen &&
                      event.key === "Escape" &&
                      activeSkillMentionToken
                    ) {
                      event.preventDefault();
                      setSkillMentionDismissedAt(activeSkillMentionToken.start);
                      return;
                    }
                    if (event.key === "ArrowDown" && slashMatches.length > 0) {
                      event.preventDefault();
                      focusSlashSuggestion(0);
                    } else if (event.key === "Escape" && slashMatches.length > 0) {
                      event.preventDefault();
                      setPrompt("");
                      composerSend.promptEdited();
                      clearDraft(composerDraftKey());
                    } else if (event.key === "Escape" && composerExpanded) {
                      event.preventDefault();
                      setComposerExpanded(false);
                    }
                  }}
                  aria-expanded={slashMatches.length > 0 || mentionOpen || skillMentionOpen}
                  aria-controls={
                    slashMatches.length > 0
                      ? "slash-suggestions"
                      : mentionOpen
                        ? "mention-suggestions"
                        : skillMentionOpen
                          ? "skill-suggestions"
                          : undefined
                  }
                />
              </div>
            </label>
            {mentionOpen ? (
              <ul
                id="mention-suggestions"
                className="suggestions suggestions--mentions"
                role="listbox"
                aria-label="Tab and file mentions"
                aria-busy={mentionView.tabsBusy || mentionView.filesBusy || undefined}
                data-mention-suggestions
              >
                {mentionView.tabs.length > 0 ? (
                  <li className="suggestions__group" role="presentation">
                    Tabs
                  </li>
                ) : null}
                {mentionView.tabs.map((tab, index) => (
                  <li
                    key={`tab-${tab.id}`}
                    role="option"
                    aria-selected={index === mentionActiveIndex}
                  >
                    <button
                      type="button"
                      className="suggestions__mention"
                      data-action="mention-tab"
                      data-mention-tab={tab.id}
                      data-active={index === mentionActiveIndex ? "true" : undefined}
                      onMouseDown={(event) => event.preventDefault()}
                      onClick={() => void insertTabMention(tab)}
                    >
                      <GlobeIcon aria-hidden width={12} height={12} />
                      <span className="suggestions__mention-title">
                        {tab.title || tab.url}
                      </span>
                      <span className="suggestions__mention-origin">
                        {originOf(tab.url) ?? ""}
                      </span>
                    </button>
                  </li>
                ))}
                {mentionView.files.length > 0 ? (
                  <li className="suggestions__group" role="presentation">
                    Files
                  </li>
                ) : null}
                {mentionView.files.map((filePath, fileIndex) => {
                  const index = mentionView.tabs.length + fileIndex;
                  return (
                    <li key={filePath} role="option" aria-selected={index === mentionActiveIndex}>
                      <button
                        type="button"
                        className="suggestions__mention"
                        data-action="mention-file"
                        data-mention-file={filePath}
                        data-active={index === mentionActiveIndex ? "true" : undefined}
                        onMouseDown={(event) => event.preventDefault()}
                        onClick={() => insertMention(filePath)}
                      >
                        <FileTextIcon aria-hidden width={12} height={12} />
                        <span>{filePath}</span>
                      </button>
                    </li>
                  );
                })}
                {mentionView.tabsBusy ? (
                  <li
                    className="suggestions__empty loading-line"
                    role="status"
                    aria-busy="true"
                    data-mention-tabs-loading
                  >
                    <Spinner />
                    Searching tabs...
                  </li>
                ) : null}
                {mentionView.filesBusy ? (
                  <li
                    className="suggestions__empty loading-line"
                    role="status"
                    aria-busy="true"
                    data-mention-files-loading
                  >
                    <Spinner />
                    Searching files...
                  </li>
                ) : null}
                {mentionView.tabsError ? (
                  <li
                    className="suggestions__empty suggestions__error"
                    role="alert"
                    data-mention-tabs-error
                  >
                    <span>{transportDetailMessage(mentionView.tabsError)}</span>
                    <button
                      type="button"
                      className="suggestions__retry"
                      data-action="retry-mention-tabs"
                      onMouseDown={(event) => event.preventDefault()}
                      onClick={retryMentionTabs}
                    >
                      Try again
                    </button>
                  </li>
                ) : null}
                {mentionView.filesError ? (
                  <li
                    className="suggestions__empty suggestions__error"
                    role="alert"
                    data-mention-files-error
                  >
                    <span>{transportDetailMessage(mentionView.filesError)}</span>
                    <button
                      type="button"
                      className="suggestions__retry"
                      data-action="retry-mention-files"
                      onMouseDown={(event) => event.preventDefault()}
                      onClick={retryMentionFiles}
                    >
                      Try again
                    </button>
                  </li>
                ) : null}
                {mentionView.emptyText ? (
                  <li className="suggestions__empty" data-mention-empty>
                    {mentionView.emptyText}
                  </li>
                ) : null}
              </ul>
            ) : null}
            {skillMentionOpen ? (
              <ul
                id="skill-suggestions"
                className="suggestions suggestions--skills"
                role="listbox"
                aria-label="Skills"
                data-skill-suggestions
              >
                {skillMentionOptions.map((skill, index) => (
                  <li
                    key={`${skill.source}:${skill.name}`}
                    role="option"
                    aria-selected={index === skillMentionActiveIndex}
                  >
                    <button
                      type="button"
                      className="suggestions__mention"
                      data-action="mention-skill"
                      data-skill-mention={skill.name}
                      data-skill-source={skill.source}
                      data-active={index === skillMentionActiveIndex ? "true" : undefined}
                      title={skill.description ?? skill.path}
                      onMouseDown={(event) => event.preventDefault()}
                      onClick={() => insertSkillMention(skill.name)}
                    >
                      <CubeIcon aria-hidden width={12} height={12} />
                      <span className="suggestions__mention-title">${skill.name}</span>
                      <span className="suggestions__mention-origin">
                        {skillSourceLabel(skill.source)}
                      </span>
                    </button>
                  </li>
                ))}
                {skillMentionOptions.length === 0 ? (
                  <li className="suggestions__empty">
                    {localImport === null ? (
                      <span className="loading-line">
                        <Spinner />
                        Loading skills...
                      </span>
                    ) : (
                      "No matching skills"
                    )}
                  </li>
                ) : null}
              </ul>
            ) : null}
            {slashMatches.length > 0 ? (
              <ul
                id="slash-suggestions"
                className="suggestions"
                aria-label="Slash commands"
                data-suggestions
              >
                {slashMatches.map((command) => (
                  <li key={command.id}>
                    <button
                      type="button"
                      data-action="slash-command"
                      data-slash-command
                      data-command={command.id}
                      onKeyDown={slashSuggestionKey}
                      onClick={() => {
                        command.action();
                        setPrompt("");
                        composerSend.promptEdited();
                        clearDraft(composerDraftKey());
                      }}
                    >
                      <span className="suggestions__icon" aria-hidden="true">
                        {command.icon}
                      </span>
                      <span className="suggestions__label">{command.label}</span>
                    </button>
                  </li>
                ))}
              </ul>
            ) : null}
            <div className="composer__footer">
              <div className="composer__start">
                <button
                  type="button"
                  className="composer__attach"
                  data-action="attach-file"
                  aria-label="Attach a file"
                  title="Attach a file"
                  onClick={() => attachInputRef.current?.click()}
                  disabled={attachView.busy}
                  aria-busy={attachView.busy || undefined}
                >
                  {attachView.busy ? (
                    <Spinner />
                  ) : (
                    <PlusIcon aria-hidden width={16} height={16} />
                  )}
                </button>
                <input
                  ref={attachInputRef}
                  type="file"
                  multiple
                  hidden
                  data-attachment-input
                  aria-label="Choose files to attach"
                  onChange={(event) => void stageAttachments(event.target.files)}
                />
                <button
                  type="button"
                  className="composer__attach composer__dictate"
                  data-action="dictate"
                  data-voice-state={voice.phase}
                  aria-label={voice.phase === "recording" ? "Stop dictation" : "Dictate"}
                  title={voice.phase === "recording" ? "Stop dictation" : "Dictate"}
                  aria-busy={voiceBusy(voice) || undefined}
                  disabled={voice.phase === "requesting" || voice.phase === "transcribing"}
                  onClick={() => {
                    if (voice.phase === "recording") {
                      stopDictation();
                      return;
                    }
                    if (voice.phase === "idle" || voice.phase === "error") {
                      void startDictation();
                    }
                  }}
                >
                  {voice.phase === "requesting" || voice.phase === "transcribing" ? (
                    <Spinner />
                  ) : voice.phase === "recording" ? (
                    <DictateStopGlyph />
                  ) : (
                    <DictateGlyph />
                  )}
                </button>
                {voice.phase === "requesting" ||
                voice.phase === "recording" ||
                voice.phase === "transcribing" ? (
                  <button
                    type="button"
                    className="composer__voice-cancel"
                    data-action="cancel-dictate"
                    onMouseDown={(event) => event.preventDefault()}
                    onClick={() => cancelDictation()}
                  >
                    Cancel
                  </button>
                ) : null}
                {voice.phase === "recording" ? (
                  <span className="composer__voice-clock" data-voice-clock aria-live="off">
                    {voiceElapsedText(
                      voice.recordingStartedAt === null
                        ? voice.elapsedMs
                        : Math.max(0, voiceClock - voice.recordingStartedAt),
                    )}
                  </span>
                ) : null}
                {voice.phase === "transcribing" ? (
                  <span className="composer__voice-status" data-voice-status aria-live="polite">
                    <Spinner />
                    <BusyLabel>Transcribing...</BusyLabel>
                  </span>
                ) : null}
                <PermissionChip
                  mode={thread?.permission_mode ?? draftPermission}
                  ceiling={grantCeiling}
                  busy={permissionView.busy}
                  onSelect={(mode) => void changePermission(mode)}
                />
                {composerBranchState ? (
                  <BranchChip
                    branch={composerBranchState.branch}
                    open={branchOpen}
                    list={branchList}
                    loading={branchListView.busy}
                    busy={branchView.busy}
                    error={
                      branchListView.error
                        ? transportDetailMessage(branchListView.error)
                        : null
                    }
                    switchError={
                      branchView.error
                        ? transportDetailMessage(branchView.error)
                        : null
                    }
                    onRetry={retryBranchSwitch}
                    onRetryLoad={retryBranchList}
                    blockedReason={
                      turnRunning ? "Wait for this chat's turn to finish." : null
                    }
                    onOpenChange={(open) => {
                      setBranchOpen(open);
                      if (open) {
                        branchListLoad.clearError();
                        branchSwitch.clearFailure();
                      }
                    }}
                    onSearch={(query) => void refreshBranches(query)}
                    onSelect={(row) => void switchBranch(row)}
                  />
                ) : null}
                {thread ? (
                  <GoalChip
                    goal={goalState}
                    busy={goalRow?.busy ?? false}
                    busyAction={goalRow?.action ?? null}
                    actionError={
                      goalMenuOpen && goalRow?.error
                        ? transportDetailMessage(goalRow.error)
                        : null
                    }
                    onRetry={retryGoalAction}
                    open={goalMenuOpen}
                    onOpenChange={setGoalMenuOpen}
                    onSet={setGoal}
                    onPause={() => runGoalAction("pause")}
                    onResume={() => runGoalAction("resume")}
                    onClear={() => runGoalAction("clear")}
                  />
                ) : null}
              </div>
              <div className="composer__end">
                <div className="composer__controls">
                  <ComposerPicker
                    harnesses={harnesses}
                    harness={selected}
                    profiles={selectedProfiles}
                    profile={activeProfile}
                    profileBusy={profileActionRow(profileActions.state, selected).busy}
                    profilesLoading={profilesLoading}
                    model={model}
                    models={models}
                    modelsLoading={modelsLoading}
                    effort={effort}
                    efforts={efforts}
                    effortSupported={effortSupported}
                    onOpen={() => {
                      void refreshProfiles();
                    }}
                    onHarness={(harness) => void switchHarness(harness)}
                    onProfile={(nextProfile) => void switchProfile(selected, nextProfile)}
                    onModel={changeModel}
                    onEffort={changeEffort}
                  />
                </div>
                <button
                  type="button"
                  className="composer__send"
                  data-action="send"
                  data-send-state={sendControl.state}
                  aria-label={sendControl.label}
                  title={sendControl.label}
                  aria-busy={
                    sendControl.state === "sending" ||
                    sendControl.state === "handoff" ||
                    sendControl.state === "attaching" ||
                    undefined
                  }
                  onClick={() => void send()}
                  disabled={sendControl.disabled}
                >
                  {sendControl.state === "sending" ||
                  sendControl.state === "handoff" ||
                  sendControl.state === "attaching" ? (
                    <Spinner />
                  ) : (
                    <ArrowUpIcon aria-hidden width={16} height={16} />
                  )}
                  <span className="sr-only">{sendControl.label}</span>
                </button>
              </div>
            </div>
          </div>
          {turnNotice ? (
            <p className="composer__notice" role="status" data-turn-notice>
              {turnNotice}
            </p>
          ) : null}
          {!firstRunLanding ? (
          <details
            className="session-settings"
            data-session-settings
            open={sessionSettingsOpen}
          >
              <summary
                onClick={(event) => {
                  event.preventDefault();
                  toggleSessionSettings();
                }}
              >
                <ChevronRightIcon aria-hidden width={12} height={12} className="disclosure-chevron" />
                <span className="session-settings__summary-row">
                  <span>Session settings</span>
                  <span
                    className="session-settings__summary"
                    title={cwd || "Host current directory"}
                  >
                    {cwd || "Host current directory"}
                  </span>
                </span>
              </summary>
              <div className="session-settings__body">
                <p className="session-settings__auth" data-harness-auth>
                  {selectedHarness?.auth.description ?? "Harness details unavailable."}
                </p>
                <div className="session-settings__fields">
                  <label>
                    Working directory
                    <input
                      name="cwd"
                      type="text"
                      value={cwd}
                      onChange={(event) => {
                        setCwd(event.target.value);
                        setProjectRootHint("");
                      }}
                      placeholder="Host current directory"
                    />
                  </label>
                  <label>
                    API key
                    <input
                      ref={apiKeyInputRef}
                      name="apiKey"
                      type="password"
                      value={apiKey}
                      onChange={(event) => {
                        apiKeyLatest.current = event.target.value;
                        setApiKey(event.target.value);
                        apiKeySave.edit(selected);
                      }}
                      aria-invalid={apiKeyView.error ? true : undefined}
                      aria-describedby={apiKeyView.error ? "api-key-error" : undefined}
                      autoComplete="off"
                    />
                  </label>
                  <button
                    type="button"
                    data-action="save-api-key"
                    onClick={() => void saveApiKey()}
                    disabled={!apiKey || apiKeyView.busy}
                    aria-busy={apiKeyView.busy || undefined}
                  >
                    {apiKeyView.busy ? <BusyLabel>Saving...</BusyLabel> : "Save key"}
                  </button>
                </div>
                {apiKeyView.error ? (
                  <div
                    id="api-key-error"
                    className="session-error session-error--row"
                    role="alert"
                    data-api-key-error
                  >
                    <span>{transportDetailMessage(apiKeyView.error)}</span>
                    {apiKeyView.retry ? (
                      <button
                        type="button"
                        className="session-error__retry"
                        data-action="retry-api-key"
                        onClick={() => {
                          retrySaveApiKey();
                          apiKeyInputRef.current?.focus();
                        }}
                      >
                        Try again
                      </button>
                    ) : null}
                  </div>
                ) : null}
              </div>
          </details>
          ) : null}
        </div>
      </section>
      )}
      {!minimalShell &&
      !firstRunLanding &&
      !shellPanelOpen &&
      (workspaceSection === "activity" ||
        workspaceSection === "changes" ||
        workspaceSection === "files" ||
        workspaceSection === "usage") ? (
        <div className="workspace-surfaces" data-section={workspaceSection}>
          {surfaces}
        </div>
      ) : null}
      </main>
      {shellPanelOpen ? (
        <aside
          className="right-panel"
          aria-label="Right panel"
          data-right-panel
          data-active={rightPanelTab}
          style={
            { "--right-panel-width": `${rightPanelWidth}px` } as CSSProperties
          }
        >
          <div className="right-panel__header">
            <div
              ref={rightTabListRef}
              className="right-panel__tabs"
              role="tablist"
              aria-label="Surfaces"
            >
              {rightTabs.map((tab, index) => {
                const active = rightPanelTab === tab.id;
                const dotTone = tab.id === "checks" ? checksTabTone : null;
                return (
                  <button
                    key={tab.id}
                    type="button"
                    role="tab"
                    className="right-panel__tab"
                    aria-selected={active}
                    aria-label={tab.label}
                    title={`${tab.label} (${tab.badge})`}
                    data-right-tab={tab.id}
                    onClick={() => openRightTab(tab.id)}
                    onKeyDown={(event) => rightTabKey(event, index)}
                  >
                    <SurfaceIcon id={tab.id} size={14} />
                    {dotTone ? (
                      <span
                        className={`right-panel__tab-dot right-panel__tab-dot--${dotTone}`}
                        aria-hidden="true"
                        data-checks-dot={dotTone}
                      />
                    ) : null}
                  </button>
                );
              })}
            </div>
            <div className="right-panel__actions">
              <button
                type="button"
                className="right-panel__action right-panel__launcher"
                data-action="open-surface-launcher"
                aria-label="Open a surface"
                aria-expanded={surfaceLauncherOpen}
                aria-controls="right-panel-body"
                title="Open a surface"
                onClick={() => setSurfaceLauncherOpen((open) => !open)}
              >
                <PlusIcon aria-hidden width={14} height={14} />
              </button>
              <button
                type="button"
                className="right-panel__action right-panel__close"
                data-action="close-right-panel"
                aria-label="Close right panel"
                title="Close right panel"
                onClick={toggleRightPanel}
              >
                <Cross2Icon aria-hidden width={14} height={14} />
              </button>
            </div>
          </div>
          <div
            id="right-panel-body"
            className="right-panel__body"
            ref={setRightPanelSlot}
          />
          <div
            className="right-panel__resize"
            role="separator"
            aria-label="Resize right panel"
            aria-orientation="vertical"
            aria-valuenow={rightPanelWidth}
            aria-valuemin={320}
            aria-valuemax={760}
            tabIndex={0}
            onPointerDown={beginRightResize}
            onKeyDown={rightResizeKey}
          />
        </aside>
      ) : null}
      {shellPanelOpen && rightPanelSlot
        ? createPortal(
            surfaceLauncherOpen ? (
              <SurfaceLauncher
                entries={rightTabs.map((tab) => ({
                  id: tab.id,
                  label: tab.label,
                  badge: tab.badge,
                }))}
                onSelect={(id) => openRightTab(id as RightTab)}
                onClose={() => {
                  setSurfaceLauncherOpen(false);
                  document
                    .querySelector<HTMLButtonElement>(
                      '[data-action="open-surface-launcher"]',
                    )
                    ?.focus();
                }}
              />
            ) : (
              surfaces
            ),
            rightPanelSlot,
          )
        : null}
      {!minimalShell && !firstRunLanding && selectedSubagent ? (
        <aside className="subagent-sheet" aria-label="Subagent detail" data-subagent-sheet>
          <div className="section-header">
            <h2>{selectedSubagent.name}</h2>
            <button
              type="button"
              data-action="close-subagent"
              onClick={() => setSelectedSubagent(null)}
            >
              Close
            </button>
          </div>
          <ul className="grant-list">
            <li><span>Status</span><span>{selectedSubagent.status}</span></li>
            <li><span>Provider</span><span>{selectedSubagent.provider}</span></li>
            <li><span>Thread</span><span>{selectedSubagent.thread_title}</span></li>
            <li><span>Turn</span><span>{selectedSubagent.turn}</span></li>
            <li><span>Effort</span><span>{selectedSubagent.effort ?? "default"}</span></li>
            <li><span>Detail</span><span>{selectedSubagent.detail ?? "None"}</span></li>
          </ul>
        </aside>
      ) : null}
      {!minimalShell && !firstRunLanding ? (
      <footer className="status-bar" data-status-bar>
        {usageChip ? (
          <button
            type="button"
            className="status-bar__usage"
            data-action="status-usage"
            data-usage-state={usageChip.state}
            title={usageChip.detail}
            onClick={() =>
              usageChip.state === "configure"
                ? revealWorkspace("settings", "settings-accounts")
                : revealWorkspace("usage", "usage-heading")
            }
          >
            <BarChartIcon aria-hidden width={13} height={13} />
            <span>{usageChip.label}</span>
          </button>
        ) : null}
        <span>{workspaceSection}</span>
        <span>{status}</span>
        <span>{thread ? thread.title : "No thread"}</span>
        <span>{terminalOpen ? "Terminal open" : "Terminal closed"}</span>
        <span>{queue.length > 0 ? `${queue.length} queued` : "Queue empty"}</span>
      </footer>
      ) : null}
      {paletteOpen ? (
        <div
          className="command-backdrop"
          role="presentation"
          onMouseDown={(event) => {
            if (event.target === event.currentTarget) closePalette(true);
          }}
        >
          <Command
            className="command-palette"
            label="Command palette"
            onKeyDown={(event) => {
              if (event.key === "Escape") {
                event.preventDefault();
                closePalette(true);
              }
            }}
          >
            <Command.Input
              autoFocus
              value={paletteQuery}
              onValueChange={setPaletteQuery}
              placeholder="Search commands, threads, files, and content"
            />
            {paletteSearching ? (
              <span
                className="command-palette__search-state loading-line"
                role="status"
                aria-busy="true"
              >
                <Spinner />
                Searching...
              </span>
            ) : null}
            <Command.List>
              {!paletteSearching ? (
                <Command.Empty>No commands found.</Command.Empty>
              ) : null}
              {commandGroups.map((entry) => (
                <Command.Group
                  key={entry.group}
                  heading={entry.group}
                  data-palette-group={entry.group}
                >
                  {entry.commands.map((command) => (
                    <Command.Item
                      key={command.id}
                      value={command.label}
                      data-palette-command={command.id}
                      onSelect={() => runCommand(command.action)}
                    >
                      <span className="command-palette__item">
                        <span
                          className="command-palette__icon"
                          aria-hidden="true"
                        >
                          {command.icon}
                        </span>
                        <span className="command-palette__label">
                          {command.label}
                        </span>
                      </span>
                      {command.hint ? (
                        <kbd className="command-palette__shortcut">
                          {command.hint}
                        </kbd>
                      ) : null}
                    </Command.Item>
                  ))}
                </Command.Group>
              ))}
              {visibleThreads.length > 0 ? (
                <Command.Group heading="Threads">
                  {visibleThreads.map((entry) => (
                    <Command.Item
                      key={entry.id}
                      value={`thread ${entry.title} ${entry.provider}`}
                      onSelect={() => runCommand(() => openThread(entry))}
                    >
                      {entry.title}
                    </Command.Item>
                  ))}
                </Command.Group>
              ) : null}
              {paletteFiles.length > 0 ? (
                <Command.Group heading="Files">
                  {paletteFiles.map((path) => (
                    <Command.Item
                      key={`file:${path}`}
                      value={`file ${path}`}
                      data-palette-file={path}
                      onSelect={() =>
                        runCommand(() => {
                          openRightPanel("files");
                          void openFile(path);
                        })
                      }
                    >
                      {path}
                    </Command.Item>
                  ))}
                </Command.Group>
              ) : null}
              {paletteGrep.length > 0 ? (
                <Command.Group heading="Content">
                  {paletteGrep.map((match) => (
                    <Command.Item
                      key={`grep:${match.path}:${match.line}`}
                      value={`content ${paletteQuery} ${match.path} ${match.text}`}
                      data-palette-grep={`${match.path}:${match.line}`}
                      onSelect={() =>
                        runCommand(() => {
                          openRightPanel("files");
                          setGrepQuery(paletteQuery);
                          void openFile(match.path);
                        })
                      }
                    >
                      <span>{match.path}:{match.line}</span>
                      <span className="tab-origin">{match.text}</span>
                    </Command.Item>
                  ))}
                </Command.Group>
              ) : null}
            </Command.List>
            <div className="command-palette__legend" aria-hidden="true">
              <span>
                <kbd>↑</kbd>
                <kbd>↓</kbd> Navigate
              </span>
              <span>
                <kbd>Enter</kbd> Run
              </span>
              <span>
                <kbd>Esc</kbd> Close
              </span>
            </div>
          </Command>
        </div>
      ) : null}
      {newThreadOpen && !minimalShell ? (
        <NewThreadDialog
          initialProject={
            thread
              ? threadProjectRoot(thread)
              : projectRootHint.trim() || cwd.trim() || defaultCwd.trim()
          }
          recentProjects={projectList}
          onClose={() => setNewThreadOpen(false)}
          onStart={startThreadIn}
        />
      ) : null}
      {threadDelete.state.target ? (
        <ThreadDeleteDialog
          target={{
            id: threadDelete.state.target.id,
            title: threadDelete.state.target.title,
            project: projectLabelFor(threadProjectRoot(threadDelete.state.target)),
            running:
              (threads.find((entry) => entry.id === threadDelete.state.target?.id)
                ?.running_turns ?? 0) > 0 ||
              (thread?.id === threadDelete.state.target.id && turnRunning),
          }}
          busy={threadDeleteDisplay.busy}
          error={
            threadDeleteDisplay.error
              ? transportDetailMessage(threadDeleteDisplay.error)
              : null
          }
          onCancel={() => closeThreadDelete(true)}
          onConfirm={() => void confirmThreadDelete()}
        />
      ) : null}
      {tourStep !== null && !minimalShell ? (
        <Tour step={tourStep} onStep={setTourStep} onDone={closeTour} />
      ) : null}
    </div>
  );
}
