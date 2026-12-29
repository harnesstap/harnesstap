import {
  useEffect,
  useId,
  useRef,
  useState,
  type ComponentType,
  type KeyboardEvent,
  type ReactNode,
  type Ref,
} from "react";
import {
  ArrowLeft,
  CheckCheck,
  Clock,
  Download,
  FileCode2,
  Folder,
  Hash,
  Info,
  Link,
  MapPin,
  Pencil,
  Plus,
  RefreshCw,
  Tag,
  TextQuote,
  Trash2,
} from "lucide-react";
import {
  AgentApiError,
  fetchLibraryResourceDetail,
  fetchLibraryResourceFiles,
  fetchProfiles,
  openResourcePath,
  removeProfileResource,
} from "../lib/agent-client";
import {
  importCodyncSkill,
  liveCodyncSkillId,
} from "../lib/api/codync-skills";
import { tildeHomePath } from "../lib/compact-path";
import { fieldKeyAction } from "../lib/library-field-edit";
import {
  deleteLibraryResource,
  isResourceConflictError,
  patchLibraryResource,
  previewLibraryResourceDelete,
  pullLibraryPluginVersions,
  switchLibraryPluginVersion,
  syncLibraryResource,
  type ResourceDeletePlan,
  type ResourceSyncResult,
} from "../lib/api/resource-mutate";
import { formatLibraryTimestamp } from "../lib/library-timestamp";
import { formatCount } from "../lib/plurals";
import {
  hostPluginVersionHint,
  hostPluginVersionOptions,
  libraryPullIsDisabled,
  libraryPullUnavailableReason,
  libraryPullVersionsTooltip,
  pluginVersionFieldVisible,
} from "../lib/plugin-host-version";
import {
  CONTAINED_FILES_PAGE_SIZE,
  isPluginTypeResource,
  pluginRefShowsMarketplaceUrl,
  resourceDetailUsesFileTree,
} from "../lib/plugin-ref-detail";
import {
  resourceOpenPath,
  resourceOpenUsesSelector,
  resourceOriginDisplay,
  resourcePathDisplay,
  resourcePathIsDirectory,
} from "../lib/resource-open-path";
import {
  RESOURCE_CONTENT_PREVIEW_LINES,
  previewResourceContent,
} from "../lib/resource-content-preview";
import {
  attachersFromResourceDetail,
  confirmableDeleteLocations,
  DISK_DELETE_CONFIRM_CHECKBOX_LABEL,
  diskDeleteDisabledExplanation,
  formatResourceDeleteAttachers,
  formatResourceDeletePlanSummary,
  formatResourceDeleteSuccess,
  protectedDeleteLocations,
  RESOURCE_DELETE_DISK_LABEL,
  deleteLocationActionLabel,
  resourceCanRemoveFromActiveProfile,
  resourceDeleteDiskDisabled,
  resourceDeleteDiskNeedsConfirmation,
} from "../lib/resource-delete";
import { formatResourceDisplayName } from "../lib/resource-display";
import { noSpellcheckProps } from "../lib/no-spellcheck";
import type { LibraryResourceDetail, PluginContainedResource } from "../lib/types";
import { Combobox } from "@/components/ui/combobox";
import { Checkbox } from "@/components/ui/checkbox";
import { Label } from "@/components/ui/label";
import { AddToProfileDialog } from "./AddToProfileDialog";
import { ConfirmDialog } from "./ConfirmDialog";
import { ExternalTextLink } from "./ExternalTextLink";
import { IconActionButton } from "./IconActionButton";
import type { LibraryDetailChromeProps } from "./LibraryDetailChrome";
import { LibraryFieldRow } from "./LibraryFieldRow";
import {
  PathAccessActions,
  REVEAL_PATH_LABEL,
} from "./PathAccessActions";
import { PluginRefResourceList } from "./PluginRefResourceList";
import { TypeIcon } from "./TypeIcon";

export interface ResourceDetailTarget {
  /** Prefer id when known; otherwise `type:name` (optional `@namespace`). */
  selector: string;
  label: string;
  pathHint?: string | null;
}

export type ResourceDetailChrome = "dialog" | "pane";

export type ResourceDetailEditingField = "name" | "description" | "content";

const DELETE_TOOLTIP = "Delete from library";

function libraryResourceNoun(type: string): string {
  if (type === "skill") {
    return "skill";
  }
  if (type === "plugin") {
    return "plugin";
  }
  return type.replaceAll("_", " ");
}

function librarySyncPreviewTooltip(type: string): string {
  const noun = libraryResourceNoun(type);
  return `Compare this ${noun} with its origin`;
}

function pendingSyncWriteTooltip(type: string): string {
  const noun = libraryResourceNoun(type);
  return `Write origin copy to this ${noun}`;
}

export interface ResourceDetailBodyProps {
  target: ResourceDetailTarget;
  baseUrl: string | null;
  token: string | null;
  disabled?: boolean;
  onSuccess?: (message: string) => void;
  onLibraryChanged?: () => void;
  onDeleted?: () => void;
  chrome?: ResourceDetailChrome;
  Chrome?: ComponentType<LibraryDetailChromeProps>;
  onBack?: () => void;
  titleId?: string;
  closeRef?: Ref<HTMLButtonElement>;
  onClose?: () => void;
  onFieldEditingChange?: (editing: boolean) => void;
  onRegisterCancelFieldEdit?: (cancel: (() => void) | null) => void;
  onConfirmOpenChange?: (open: boolean) => void;
  onBusyChange?: (busy: boolean) => void;
  onOpenOwningPlugin?: (pluginName: string) => void;
  showBack?: boolean;
  duplicatePluginNames?: ReadonlySet<string>;
}

function displayName(
  resource: LibraryResourceDetail,
  duplicateNames?: ReadonlySet<string>,
): string {
  return formatResourceDisplayName(resource, {
    disambiguatePlugin: duplicateNames?.has(resource.name) ?? false,
  });
}

function isUntrackedDetail(resource: LibraryResourceDetail): boolean {
  return (
    resource.origin_kind === "untracked" ||
    resource.id.startsWith("untracked:")
  );
}

function isLiveCodyncDetail(resource: LibraryResourceDetail): boolean {
  return liveCodyncSkillId(resource) !== null;
}

function isSyncableDetail(resource: LibraryResourceDetail): boolean {
  if (isPluginTypeResource(resource.type)) {
    return false;
  }
  return resource.origin_kind === "marketplace_link";
}

function isPullableDetail(resource: LibraryResourceDetail): boolean {
  return (
    isPluginTypeResource(resource.type) &&
    resource.origin_kind === "marketplace_link"
  );
}

function quoteResource(resource: { type: string; name: string }): string {
  return `${resource.type} "${resource.name}"`;
}

function errorMessage(error: unknown, fallback: string): string {
  if (error instanceof AgentApiError) {
    return error.message;
  }
  if (error instanceof Error) {
    return error.message;
  }
  return fallback;
}

function descriptionNeedsTextarea(value: string): boolean {
  return value.includes("\n") || value.length > 80;
}

function draftForField(
  field: ResourceDetailEditingField,
  resource: LibraryResourceDetail,
): string {
  switch (field) {
    case "name":
      return resource.name;
    case "description":
      return resource.description ?? "";
    case "content":
      return resource.content;
    default: {
      const _exhaustive: never = field;
      return _exhaustive;
    }
  }
}

export function ResourceDetailBody({
  target,
  baseUrl,
  token,
  disabled = false,
  onSuccess,
  onLibraryChanged,
  onDeleted,
  chrome = "dialog",
  Chrome,
  onBack,
  titleId: titleIdProp,
  closeRef,
  onClose,
  onFieldEditingChange,
  onRegisterCancelFieldEdit,
  onConfirmOpenChange,
  onBusyChange,
  onOpenOwningPlugin,
  showBack = true,
  duplicatePluginNames,
}: ResourceDetailBodyProps) {
  const generatedTitleId = useId();
  const titleId = titleIdProp ?? generatedTitleId;
  const editorRef = useRef<HTMLInputElement | HTMLTextAreaElement | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [detail, setDetail] = useState<LibraryResourceDetail | null>(null);
  const [preview, setPreview] = useState<ResourceSyncResult | null>(null);
  const [mutating, setMutating] = useState(false);
  const [confirm, setConfirm] = useState<"delete" | "overwrite" | null>(null);
  const [deletePlan, setDeletePlan] = useState<ResourceDeletePlan | null>(null);
  const [deleteForceChecked, setDeleteForceChecked] = useState(false);
  const deleteForceId = useId();
  const deleteDiskId = useId();
  const [deleteDiskChecked, setDeleteDiskChecked] = useState(false);
  const [protectionPlan, setProtectionPlan] = useState<ResourceDeletePlan | null>(
    null,
  );
  const [editingField, setEditingField] = useState<ResourceDetailEditingField | null>(
    null,
  );
  const [draft, setDraft] = useState("");
  const [fieldError, setFieldError] = useState<string | null>(null);
  const [descriptionMultiline, setDescriptionMultiline] = useState(false);
  const [openingPath, setOpeningPath] = useState<string | null>(null);
  const [containedFiles, setContainedFiles] = useState<PluginContainedResource[]>(
    [],
  );
  const [containedHasMore, setContainedHasMore] = useState(false);
  const [containedLoading, setContainedLoading] = useState(false);
  const [containedVisible, setContainedVisible] = useState(
    CONTAINED_FILES_PAGE_SIZE,
  );
  const [addProfileOpen, setAddProfileOpen] = useState(false);
  const [profileNames, setProfileNames] = useState<string[]>([]);
  const [profileName, setProfileName] = useState<string | null>(null);

  const busy = mutating;
  const chromeLocked = disabled || !baseUrl || loading;
  const untracked = detail ? isUntrackedDetail(detail) : true;
  const liveCodync = detail ? isLiveCodyncDetail(detail) : false;
  const fieldsReadOnly = untracked || liveCodync || disabled || !baseUrl;
  const typeLabel = detail ? detail.type.replaceAll("_", " ") : "";

  async function loadContainedFiles(
    next: LibraryResourceDetail,
    isCancelled?: () => boolean,
  ): Promise<void> {
    if (!baseUrl || !resourceDetailUsesFileTree(next)) {
      if (isCancelled?.()) {
        return;
      }
      setContainedFiles([]);
      setContainedHasMore(false);
      setContainedVisible(CONTAINED_FILES_PAGE_SIZE);
      setContainedLoading(false);
      return;
    }
    setContainedLoading(true);
    setContainedVisible(CONTAINED_FILES_PAGE_SIZE);
    try {
      const page = await fetchLibraryResourceFiles(baseUrl, token, target.selector, {
        pathHint: target.pathHint,
        limit: CONTAINED_FILES_PAGE_SIZE,
        offset: 0,
      });
      if (isCancelled?.()) {
        return;
      }
      setContainedFiles(page.files);
      setContainedHasMore(page.has_more);
    } catch {
      if (isCancelled?.()) {
        return;
      }
      setContainedFiles([]);
      setContainedHasMore(false);
    } finally {
      if (!isCancelled?.()) {
        setContainedLoading(false);
      }
    }
  }

  async function refreshLoadedDetail(): Promise<LibraryResourceDetail> {
    const next = await fetchLibraryResourceDetail(baseUrl ?? "", token, target.selector, {
      pathHint: target.pathHint,
      includeContained: false,
    });
    setDetail(next);
    await loadContainedFiles(next);
    return next;
  }

  async function revealContainedFiles(mode: "more" | "all"): Promise<void> {
    if (!baseUrl) {
      return;
    }
    if (mode === "more" && containedVisible < containedFiles.length) {
      setContainedVisible((current) =>
        Math.min(current + CONTAINED_FILES_PAGE_SIZE, containedFiles.length),
      );
      return;
    }
    if (!containedHasMore) {
      setContainedVisible(
        mode === "all"
          ? containedFiles.length
          : Math.min(containedVisible + CONTAINED_FILES_PAGE_SIZE, containedFiles.length),
      );
      return;
    }
    setContainedLoading(true);
    try {
      const page = await fetchLibraryResourceFiles(baseUrl, token, target.selector, {
        pathHint: target.pathHint,
        limit: mode === "all" ? undefined : CONTAINED_FILES_PAGE_SIZE,
        offset: containedFiles.length,
      });
      const nextFiles = [...containedFiles, ...page.files];
      setContainedFiles(nextFiles);
      setContainedHasMore(page.has_more);
      setContainedVisible(
        mode === "all"
          ? nextFiles.length
          : Math.min(containedVisible + CONTAINED_FILES_PAGE_SIZE, nextFiles.length),
      );
    } catch (loadError: unknown) {
      setActionError(errorMessage(loadError, "Could not load resource files"));
    } finally {
      setContainedLoading(false);
    }
  }

  useEffect(() => {
    onFieldEditingChange?.(editingField !== null);
  }, [editingField, onFieldEditingChange]);

  useEffect(() => {
    if (!baseUrl || !liveCodync) {
      setProfileNames([]);
      setProfileName(null);
      return;
    }
    let cancelled = false;
    void fetchProfiles(baseUrl, token)
      .then((profiles) => {
        if (cancelled) {
          return;
        }
        const names = profiles.map((profile) => profile.name);
        setProfileNames(names);
        setProfileName((current) => current && names.includes(current) ? current : names[0] ?? null);
      })
      .catch(() => {
        if (!cancelled) {
          setProfileNames([]);
          setProfileName(null);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [baseUrl, token, liveCodync]);

  useEffect(() => {
    onRegisterCancelFieldEdit?.(() => {
      setEditingField(null);
      setDraft("");
      setFieldError(null);
    });
    return () => {
      onRegisterCancelFieldEdit?.(null);
    };
  }, [onRegisterCancelFieldEdit]);

  useEffect(() => {
    onConfirmOpenChange?.(confirm !== null);
  }, [confirm, onConfirmOpenChange]);

  useEffect(() => {
    onBusyChange?.(busy);
  }, [busy, onBusyChange]);

  useEffect(() => {
    if (editingField) {
      editorRef.current?.focus();
    }
  }, [editingField]);

  useEffect(() => {
    if (!target || !baseUrl) {
      setDetail(null);
      setError(null);
      setActionError(null);
      setLoading(false);
      setPreview(null);
      setConfirm(null);
      setDeleteForceChecked(false);
      setEditingField(null);
      setFieldError(null);
      setOpeningPath(null);
      setProtectionPlan(null);
      setContainedFiles([]);
      setContainedHasMore(false);
      setContainedLoading(false);
      setContainedVisible(CONTAINED_FILES_PAGE_SIZE);
      return;
    }

    let cancelled = false;
    setLoading(true);
    setError(null);
    setActionError(null);
    setDetail(null);
    setPreview(null);
    setEditingField(null);
    setFieldError(null);
    setOpeningPath(null);
    setProtectionPlan(null);
    setContainedFiles([]);
    setContainedHasMore(false);
    setContainedLoading(false);
    setContainedVisible(CONTAINED_FILES_PAGE_SIZE);
    void fetchLibraryResourceDetail(baseUrl, token, target.selector, {
      pathHint: target.pathHint,
      includeContained: false,
    })
      .then(async (next) => {
        if (cancelled) {
          return;
        }
        setDetail(next);
        setLoading(false);
        await loadContainedFiles(next, () => cancelled);
      })
      .catch((loadError: unknown) => {
        if (!cancelled) {
          setError(errorMessage(loadError, "Could not load resource details"));
          setLoading(false);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [target.selector, target.pathHint, baseUrl, token]);

  useEffect(() => {
    if (!baseUrl || !detail || isUntrackedDetail(detail) || isLiveCodyncDetail(detail)) {
      setProtectionPlan(null);
      return;
    }
    let cancelled = false;
    void previewLibraryResourceDelete(baseUrl, token, target.selector)
      .then((plan) => {
        if (!cancelled) {
          setProtectionPlan(plan);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setProtectionPlan(null);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [baseUrl, token, target.selector, detail]);

  async function startEdit(field: ResourceDetailEditingField): Promise<void> {
    if (!detail || fieldsReadOnly) {
      return;
    }
    if (editingField && editingField !== field) {
      const committed = await commitField(editingField, draft);
      if (!committed) {
        return;
      }
    }
    const nextDraft = draftForField(field, detail);
    setEditingField(field);
    setDraft(nextDraft);
    setFieldError(null);
    if (field === "description") {
      setDescriptionMultiline(descriptionNeedsTextarea(nextDraft));
    }
  }

  function cancelEdit(): void {
    setEditingField(null);
    setDraft("");
    setFieldError(null);
  }

  async function commitField(
    field: ResourceDetailEditingField,
    value: string,
  ): Promise<boolean> {
    if (!baseUrl || !target || !detail || editingField !== field) {
      return false;
    }
    const trimmedName = field === "name" ? value.trim() : value;
    const original = draftForField(field, detail);
    if (field === "name" && trimmedName.length === 0) {
      setFieldError("Name is required");
      return false;
    }
    const nextValue = field === "name" ? trimmedName : value;
    if (nextValue === original) {
      setEditingField(null);
      setFieldError(null);
      return true;
    }
    setMutating(true);
    setFieldError(null);
    try {
      const patch =
        field === "name"
          ? { name: nextValue }
          : field === "description"
            ? { description: nextValue }
            : { content: nextValue };
      await patchLibraryResource(baseUrl, token, target.selector, patch);
      await refreshLoadedDetail();
      setEditingField((current) => (current === field ? null : current));
      setFieldError(null);
      onLibraryChanged?.();
      return true;
    } catch (patchError: unknown) {
      setFieldError(errorMessage(patchError, "Could not update resource"));
      return false;
    } finally {
      setMutating(false);
    }
  }

  function onEditorKeyDown(
    field: ResourceDetailEditingField,
    event: KeyboardEvent<HTMLInputElement | HTMLTextAreaElement>,
  ): void {
    const action = fieldKeyAction(event.key, {
      multiline: event.currentTarget.tagName === "TEXTAREA",
    });
    if (action === "commit") {
      event.preventDefault();
      void commitField(field, event.currentTarget.value);
      return;
    }
    if (action === "cancel") {
      event.preventDefault();
      event.stopPropagation();
      cancelEdit();
    }
  }

  async function runSync(onConflict: "fail" | "overwrite", dryRun: boolean) {
    if (!baseUrl || !target || !detail) {
      return;
    }
    setMutating(true);
    setActionError(null);
    try {
      const result = await syncLibraryResource(baseUrl, token, target.selector, {
        dry_run: dryRun,
        on_conflict: onConflict,
      });
      if (dryRun) {
        setPreview(result);
        return;
      }
      setPreview(null);
      onSuccess?.(`Synced ${quoteResource(detail)}`);
      await refreshLoadedDetail();
      onLibraryChanged?.();
    } catch (syncError: unknown) {
      if (!dryRun && isResourceConflictError(syncError)) {
        setConfirm("overwrite");
        return;
      }
      setActionError(errorMessage(syncError, "Could not sync resource"));
    } finally {
      setMutating(false);
    }
  }

  async function runAddCodyncToProfile() {
    if (!baseUrl || !detail || !profileName) {
      return;
    }
    const skillId = liveCodyncSkillId(detail);
    if (!skillId) {
      return;
    }
    setMutating(true);
    setActionError(null);
    try {
      const imported = await importCodyncSkill(baseUrl, token, {
        id: skillId,
        profile: profileName,
      });
      setAddProfileOpen(false);
      onSuccess?.(`Added ${imported.resource.name} to ${profileName}`);
      onLibraryChanged?.();
    } catch (importError: unknown) {
      setActionError(errorMessage(importError, "Could not import the Codync skill"));
    } finally {
      setMutating(false);
    }
  }

  async function openDeleteConfirm() {
    if (!baseUrl || !target || !detail) {
      return;
    }
    setMutating(true);
    setActionError(null);
    try {
      const plan = await previewLibraryResourceDelete(baseUrl, token, target.selector);
      setDeletePlan(plan);
      setDeleteForceChecked(false);
      setDeleteDiskChecked(false);
      setConfirm("delete");
    } catch (planError: unknown) {
      setActionError(errorMessage(planError, "Could not preview resource delete"));
    } finally {
      setMutating(false);
    }
  }

  async function runDelete(mode: "library" | "library_and_disk") {
    if (!baseUrl || !target || !detail) {
      return;
    }
    setMutating(true);
    setActionError(null);
    try {
      const result = await deleteLibraryResource(
        baseUrl,
        token,
        target.selector,
        mode,
        {
          force:
            mode === "library_and_disk" &&
            resourceDeleteDiskNeedsConfirmation(deletePlan),
        },
      );
      onSuccess?.(
        formatResourceDeleteSuccess(mode, quoteResource(detail), result),
      );
      onLibraryChanged?.();
      closeDeleteConfirm();
      onDeleted?.();
    } catch (deleteError: unknown) {
      setActionError(errorMessage(deleteError, "Could not delete resource"));
    } finally {
      setMutating(false);
    }
  }

  async function runRemoveFromActive() {
    if (!baseUrl || !target || !detail) {
      return;
    }
    const attachers = attachersFromResourceDetail(detail);
    if (!attachers.active_profile) {
      return;
    }
    setMutating(true);
    setActionError(null);
    try {
      await removeProfileResource(baseUrl, token, attachers.active_profile, {
        resourceType: detail.type,
        resourceName: detail.name,
      });
      onSuccess?.(
        `Removed ${quoteResource(detail)} from ${attachers.active_profile}`,
      );
      await refreshLoadedDetail();
      onLibraryChanged?.();
    } catch (removeError: unknown) {
      setActionError(
        errorMessage(removeError, "Could not remove resource from active profile"),
      );
    } finally {
      setMutating(false);
    }
  }

  async function runSwitchVersion(version: string): Promise<void> {
    if (!baseUrl || !target || !detail) {
      return;
    }
    setMutating(true);
    setActionError(null);
    try {
      const result = await switchLibraryPluginVersion(
        baseUrl,
        token,
        target.selector,
        version,
      );
      onSuccess?.(`Using ${detail.name} ${result.version}`);
      await refreshLoadedDetail();
      onLibraryChanged?.();
    } catch (switchError: unknown) {
      setActionError(errorMessage(switchError, "Could not switch plugin version"));
    } finally {
      setMutating(false);
    }
  }

  async function runPull(): Promise<void> {
    if (!baseUrl || !target || !detail || libraryPullIsDisabled(detail.pull_unavailable_reason)) {
      return;
    }
    setMutating(true);
    setActionError(null);
    try {
      await pullLibraryPluginVersions(baseUrl, token, target.selector);
      onSuccess?.(`Pulled ${detail.name} versions`);
      await refreshLoadedDetail();
      onLibraryChanged?.();
    } catch (pullError: unknown) {
      setActionError(errorMessage(pullError, "Could not pull plugin versions"));
    } finally {
      setMutating(false);
    }
  }

  async function openContainedPath(path: string, reveal = false): Promise<void> {
    if (!baseUrl || openingPath) {
      return;
    }
    setOpeningPath(path);
    setActionError(null);
    try {
      await openResourcePath(baseUrl, token, { path, reveal });
    } catch (openError: unknown) {
      setActionError(
        errorMessage(
          openError,
          reveal ? "Could not reveal path in Finder" : "Could not open file in editor",
        ),
      );
    } finally {
      setOpeningPath(null);
    }
  }

  async function openCurrentResource(reveal: boolean): Promise<void> {
    if (!baseUrl || !detail || openingPath) {
      return;
    }
    const actionPath = resourceOpenPath(detail);
    if (!actionPath) {
      return;
    }
    const trackingPath = actionPath;
    setOpeningPath(trackingPath);
    setActionError(null);
    try {
      if (resourceOpenUsesSelector(detail)) {
        await openResourcePath(baseUrl, token, {
          selector: target.selector,
          pathHint: actionPath,
          reveal,
        });
      } else {
        await openResourcePath(baseUrl, token, { path: actionPath, reveal });
      }
    } catch (openError: unknown) {
      setActionError(
        errorMessage(
          openError,
          reveal ? "Could not reveal path in Finder" : "Could not open file in editor",
        ),
      );
    } finally {
      setOpeningPath(null);
    }
  }

  function renderPathValue(display: string, canReveal: boolean): ReactNode {
    if (!display) {
      return undefined;
    }
    return (
      <button
        type="button"
        className="library-field-path-button"
        title={REVEAL_PATH_LABEL}
        aria-label={`${REVEAL_PATH_LABEL}: ${display}`}
        disabled={disabled || !baseUrl || loading || Boolean(openingPath) || !canReveal}
        onClick={() => void openCurrentResource(true)}
      >
        {display}
      </button>
    );
  }

  function renderPathActions(
    path: string,
    showEditor: boolean,
    currentResource = false,
  ): ReactNode {
    if (!path) {
      return null;
    }
    return (
      <PathAccessActions
        path={path}
        disabled={disabled || !baseUrl || loading || (currentResource && !canOpenCurrent)}
        opening={openingPath === path}
        showEditor={showEditor}
        onReveal={(next) => {
          if (currentResource) {
            void openCurrentResource(true);
            return;
          }
          void openContainedPath(next, true);
        }}
        onOpenEditor={(next) => {
          if (currentResource) {
            void openCurrentResource(false);
            return;
          }
          void openContainedPath(next, false);
        }}
      />
    );
  }

  const displayPath = detail ? resourcePathDisplay(detail) : "";
  const actionPath = detail ? resourceOpenPath(detail) : "";
  const canOpenCurrent = Boolean(detail && actionPath);
  const showSync = Boolean(detail && !isUntrackedDetail(detail) && isSyncableDetail(detail));
  const showPull = Boolean(detail && !isUntrackedDetail(detail) && isPullableDetail(detail));
  const pullUnavailableReason = detail
    ? libraryPullUnavailableReason(detail.pull_unavailable_reason)
    : null;
  const pullDisabled =
    chromeLocked || busy || libraryPullIsDisabled(pullUnavailableReason);
  const showDelete = Boolean(detail && !isUntrackedDetail(detail) && !isLiveCodyncDetail(detail));
  const showAddCodync = Boolean(detail && isLiveCodyncDetail(detail));
  const showApply = Boolean(preview && preview.updated.length > 0);
  const deleteAttachers = detail ? attachersFromResourceDetail(detail) : null;
  const deleteAttacherCopy = deleteAttachers
    ? formatResourceDeleteAttachers(deleteAttachers)
    : null;
  const canRemoveFromActive = deleteAttachers
    ? resourceCanRemoveFromActiveProfile(deleteAttachers)
    : false;
  const deletePlanSummary = deletePlan
    ? formatResourceDeletePlanSummary(deletePlan)
    : null;
  const diskDeleteDisabled = resourceDeleteDiskDisabled(deletePlan);
  const diskDeleteNeedsConfirm = resourceDeleteDiskNeedsConfirmation(deletePlan);
  const diskDeleteHint = diskDeleteDisabledExplanation(deletePlan);
  const inspectDiskHint = diskDeleteDisabledExplanation(protectionPlan);
  const owningPlugins = deleteAttachers?.plugins ?? [];

  const actionButtons = (
    <>
      {showAddCodync ? (
        <IconActionButton
          primary
          disabled={chromeLocked || busy || profileNames.length === 0}
          title={
            profileNames.length === 0
              ? "No profile yet"
              : "Add this Codync skill to a profile"
          }
          label="Add to profile"
          showLabel
          onClick={() => setAddProfileOpen(true)}
          busy={busy}
          spinnerSize={14}
          icon={<Plus size={16} aria-hidden />}
        />
      ) : null}
      {showPull ? (
        <IconActionButton
          primary
          disabled={pullDisabled}
          title={libraryPullVersionsTooltip(pullUnavailableReason)}
          label="Pull"
          showLabel
          onClick={() => void runPull()}
          busy={busy}
          spinnerSize={14}
          icon={<Download size={16} aria-hidden />}
        />
      ) : null}
      {showSync ? (
        <IconActionButton
          primary
          disabled={chromeLocked || busy}
          title={detail ? librarySyncPreviewTooltip(detail.type) : undefined}
          label="Sync"
          showLabel
          onClick={() => void runSync("fail", true)}
          busy={busy}
          spinnerSize={14}
          icon={<RefreshCw size={16} aria-hidden />}
        />
      ) : null}
      {showApply ? (
        <IconActionButton
          primary
          disabled={chromeLocked || busy}
          title={detail ? pendingSyncWriteTooltip(detail.type) : undefined}
          label="Write"
          showLabel
          onClick={() => void runSync("fail", false)}
          busy={busy}
          spinnerSize={14}
          icon={<CheckCheck size={16} aria-hidden />}
        />
      ) : null}
      {showDelete && inspectDiskHint ? (
        <IconActionButton
          disabled={chromeLocked}
          label="Disk delete blocked"
          icon={<Info size={16} aria-hidden />}
        />
      ) : null}
      {showDelete ? (
        <IconActionButton
          disabled={chromeLocked || busy}
          title={DELETE_TOOLTIP}
          label="Delete"
          onClick={() => void openDeleteConfirm()}
          icon={<Trash2 size={16} aria-hidden />}
        />
      ) : null}
    </>
  );

  const nameEditor =
    chrome === "pane" && editingField === "name" ? (
      <input
        ref={editorRef as Ref<HTMLInputElement>}
        className="library-detail-title-input"
        value={draft}
        aria-label="Name"
        aria-invalid={fieldError ? true : undefined}
        disabled={busy}
        onChange={(event) => setDraft(event.target.value)}
        onBlur={(event) => void commitField("name", event.target.value)}
        onKeyDown={(event) => onEditorKeyDown("name", event)}
        {...noSpellcheckProps}
      />
    ) : (
      <span
        className={
          chrome === "pane" && !fieldsReadOnly
            ? "library-detail-title-display"
            : undefined
        }
        tabIndex={chrome === "pane" && !fieldsReadOnly ? 0 : undefined}
        onClick={() => {
          if (chrome === "pane" && !fieldsReadOnly) {
            void startEdit("name");
          }
        }}
        onKeyDown={(event) => {
          if (event.key === "Enter" && chrome === "pane" && !fieldsReadOnly) {
            event.preventDefault();
            void startEdit("name");
          }
        }}
        onDoubleClick={() => {
          if (chrome === "pane") {
            void startEdit("name");
          }
        }}
      >
        {detail ? displayName(detail, duplicatePluginNames) : target.label}
        {chrome === "pane" && !fieldsReadOnly ? (
          <IconActionButton
            className="library-field-edit-trigger"
            label="Edit"
            onClick={(event) => {
              event.preventDefault();
              event.stopPropagation();
              void startEdit("name");
            }}
            icon={<Pencil size={14} aria-hidden />}
          />
        ) : null}
      </span>
    );

  function renderEditor(
    field: "description" | "content",
    multiline: boolean,
  ): ReactNode {
    if (multiline) {
      return (
        <textarea
          ref={editorRef as Ref<HTMLTextAreaElement>}
          className={
            field === "content"
              ? "library-field-editor library-field-editor-content mono"
              : "library-field-editor"
          }
          value={draft}
          aria-label={field === "content" ? "Content" : "Description"}
          aria-invalid={fieldError ? true : undefined}
          disabled={busy}
          rows={field === "content" ? 12 : 4}
          onChange={(event) => setDraft(event.target.value)}
          onKeyDown={(event) => onEditorKeyDown(field, event)}
          {...noSpellcheckProps}
        />
      );
    }
    return (
      <input
        ref={editorRef as Ref<HTMLInputElement>}
        className="library-field-editor"
        value={draft}
        aria-label="Description"
        aria-invalid={fieldError ? true : undefined}
        disabled={busy}
        onChange={(event) => setDraft(event.target.value)}
        onBlur={(event) => void commitField(field, event.target.value)}
        onKeyDown={(event) => onEditorKeyDown(field, event)}
        {...noSpellcheckProps}
      />
    );
  }

  const versionHint = detail
    ? hostPluginVersionHint(detail.advertised_version, detail.current_version)
    : null;

  const containedFileList = (
    <PluginRefResourceList
      resources={containedFiles}
      openingPath={openingPath}
      disabled={disabled || !baseUrl || loading}
      onReveal={(path) => void openContainedPath(path, true)}
      onOpenEditor={(path) => void openContainedPath(path, false)}
      onSync={showSync ? () => void runSync("fail", true) : undefined}
      syncBusy={busy}
      filesLoading={containedLoading}
      hasMore={containedHasMore}
      visibleCount={containedVisible}
      onShowMore={() => void revealContainedFiles("more")}
      onShowAll={() => void revealContainedFiles("all")}
    />
  );

  const fields: ReactNode = loading ? (
    <p className="muted">Loading details...</p>
  ) : !detail && error ? (
    <div className="banner error" role="alert">
      <div>{error}</div>
      {target.pathHint ? (
        <div className="muted mono resource-detail-path-hint">
          {target.pathHint}
        </div>
      ) : null}
    </div>
  ) : detail ? (
    <>
      {actionError ? (
        <div className="banner error" role="alert">
          <div>{actionError}</div>
        </div>
      ) : null}
      {chrome === "pane" && editingField === "name" && fieldError ? (
        <p className="library-field-error">{fieldError}</p>
      ) : null}
      {isPluginTypeResource(detail.type) ? (
        <>
          <h3 className="library-detail-section">Details</h3>
          <LibraryFieldRow
            icon={<TypeIcon type={detail.type} />}
            fieldName="Type"
            readOnly
            display={typeLabel}
            editing={false}
            onStartEdit={() => undefined}
          />
          <LibraryFieldRow
            icon={<MapPin size={16} aria-hidden />}
            fieldName="Origin"
            readOnly
            display={resourceOriginDisplay(detail)}
            editing={false}
            onStartEdit={() => undefined}
          />
          {pluginRefShowsMarketplaceUrl(detail) ? (
            <LibraryFieldRow
              icon={<Link size={16} aria-hidden />}
              fieldName="Marketplace URL"
              readOnly
              mono
              display={<ExternalTextLink href={detail.marketplace_url ?? ""} />}
              editing={false}
              onStartEdit={() => undefined}
            />
          ) : null}
          {pluginVersionFieldVisible(detail) ? (
            <LibraryFieldRow
              icon={<Tag size={16} aria-hidden />}
              fieldName="Version"
              readOnly
              mono
              display={
                <div className="library-field-version">
                  <div className="library-field-version-select">
                    <Combobox
                      value={detail.current_version ?? ""}
                      options={hostPluginVersionOptions(
                        detail.available_versions ?? [],
                      )}
                      disabled={disabled || busy || !baseUrl}
                      placeholder={
                        (detail.available_versions?.length ?? 0) > 0
                          ? "Select version"
                          : "Pull to list versions"
                      }
                      emptyLabel="No versions match"
                      aria-label="Plugin version"
                      onValueChange={(next) => {
                        if (!next) {
                          return;
                        }
                        void runSwitchVersion(next);
                      }}
                    />
                  </div>
                  {versionHint ? (
                    <p className="library-field-version-hint">{versionHint}</p>
                  ) : null}
                </div>
              }
              placeholder="Unknown"
              editing={false}
              onStartEdit={() => undefined}
            />
          ) : null}
          <LibraryFieldRow
            icon={<Folder size={16} aria-hidden />}
            fieldName="Path"
            readOnly
            mono
            display={renderPathValue(displayPath, canOpenCurrent)}
            placeholder="Install path not found"
            editing={false}
            onStartEdit={() => undefined}
            iconButtonLabel={REVEAL_PATH_LABEL}
            onIconClick={
              canOpenCurrent ? () => void openCurrentResource(true) : undefined
            }
            action={renderPathActions(actionPath, false, true)}
          />
          <LibraryFieldRow
            icon={<Clock size={16} aria-hidden />}
            fieldName="Updated"
            readOnly
            mono
            display={formatLibraryTimestamp(detail.updated_at)}
            editing={false}
            onStartEdit={() => undefined}
          />
          {containedFileList}
        </>
      ) : (
        <>
          <h3 className="library-detail-section">Details</h3>
          <LibraryFieldRow
            icon={<TypeIcon type={detail.type} />}
            fieldName="Type"
            readOnly
            display={typeLabel}
            editing={false}
            onStartEdit={() => undefined}
          />
          <LibraryFieldRow
            icon={<TextQuote size={16} aria-hidden />}
            fieldName="Description"
            readOnly={fieldsReadOnly}
            display={detail.description}
            placeholder="No description"
            editing={editingField === "description"}
            error={editingField === "description" ? fieldError : null}
            multiline={descriptionMultiline}
            onStartEdit={() => void startEdit("description")}
            onCommit={() => void commitField("description", draft)}
            onCancel={cancelEdit}
          >
            {renderEditor("description", descriptionMultiline)}
          </LibraryFieldRow>
          {detail.namespace ? (
            <LibraryFieldRow
              icon={<Hash size={16} aria-hidden />}
              fieldName="Namespace"
              readOnly
              display={detail.namespace}
              editing={false}
              onStartEdit={() => undefined}
            />
          ) : null}
          <LibraryFieldRow
            icon={<Folder size={16} aria-hidden />}
            fieldName="Path"
            readOnly
            mono
            display={renderPathValue(displayPath, canOpenCurrent) ?? (detail.source || "-")}
            editing={false}
            onStartEdit={() => undefined}
            iconButtonLabel={REVEAL_PATH_LABEL}
            onIconClick={
              canOpenCurrent ? () => void openCurrentResource(true) : undefined
            }
            action={renderPathActions(actionPath, !resourcePathIsDirectory(detail), true)}
          />
          <LibraryFieldRow
            icon={<MapPin size={16} aria-hidden />}
            fieldName="Origin"
            readOnly
            display={resourceOriginDisplay(detail)}
            editing={false}
            onStartEdit={() => undefined}
          />
          <LibraryFieldRow
            icon={<Clock size={16} aria-hidden />}
            fieldName="Updated"
            readOnly
            mono
            display={formatLibraryTimestamp(detail.updated_at)}
            editing={false}
            onStartEdit={() => undefined}
          />
          {containedFiles.length > 0 ||
          (containedLoading && resourceDetailUsesFileTree(detail)) ? (
            containedFileList
          ) : (
            <>
              <LibraryFieldRow
                icon={<FileCode2 size={16} aria-hidden />}
                fieldName="Content"
                readOnly={fieldsReadOnly}
                display={
                  detail.content ? (
                    <pre className="resource-detail-content">
                      <code>
                        {previewResourceContent(
                          detail.content,
                          RESOURCE_CONTENT_PREVIEW_LINES,
                        )}
                      </code>
                    </pre>
                  ) : undefined
                }
                placeholder="No content"
                editing={editingField === "content"}
                error={editingField === "content" ? fieldError : null}
                multiline
                onStartEdit={() => void startEdit("content")}
                onCommit={() => void commitField("content", draft)}
                onCancel={cancelEdit}
              >
                {renderEditor("content", true)}
              </LibraryFieldRow>
              {detail.content_truncated ? (
                <p className="muted resource-detail-truncated">
                  Content truncated for preview.
                </p>
              ) : null}
            </>
          )}
        </>
      )}
      {preview ? (
        <div className="resource-detail-sync-preview">
          <p className="muted">
            Checked {formatCount(preview.checked, "resource")} · {preview.updated.length}{" "}
            updated, {preview.unchanged.length} unchanged,{" "}
            {preview.skipped.length} skipped, {preview.stale.length} stale
          </p>
          {preview.stale.map((entry) => (
            <p
              key={`${entry.resource.id}:${entry.reason}`}
              className="muted"
            >
              {entry.resource.type}:{entry.resource.name}: {entry.reason}
            </p>
          ))}
        </div>
      ) : null}
    </>
  ) : (
    <p className="muted">No details available.</p>
  );

  const closeDeleteConfirm = () => {
    setConfirm(null);
    setDeletePlan(null);
    setDeleteForceChecked(false);
    setDeleteDiskChecked(false);
  };
  const protectedLocations = deletePlan ? protectedDeleteLocations(deletePlan) : [];
  const diskGroups = deletePlanSummary
    ? deletePlanSummary.groups
        .map((group) => ({
          ...group,
          locations: group.locations.filter((location) => location.action !== "protected"),
        }))
        .filter((group) => group.locations.length > 0)
    : [];

  const confirms = (
    <>
      <ConfirmDialog
        open={confirm === "delete" && detail !== null}
        title="Delete this resource?"
        tone="destructive"
        description={
          detail
            ? `Delete ${detail.type} "${detail.name}" from the library. Files on disk stay unless you also delete them.`
            : ""
        }
        confirmLabel="Delete"
        cancelLabel="Cancel"
        confirmBusy={busy}
        confirmDisabled={deleteDiskChecked && diskDeleteNeedsConfirm && !deleteForceChecked}
        confirmHint="Confirm deleting the changed copy on disk"
        onConfirm={() => void runDelete(deleteDiskChecked ? "library_and_disk" : "library")}
        onCancel={() => {
          if (!busy) {
            closeDeleteConfirm();
          }
        }}
      >
        {deleteAttacherCopy ? (
          <div className="muted resource-delete-attachers">
            {deleteAttacherCopy.profilesLine ? (
              <p>
                {deleteAttacherCopy.profilesLine}
                {canRemoveFromActive && deleteAttachers?.active_profile ? (
                  <>
                    {" "}
                    <button
                      type="button"
                      className="link-btn"
                      disabled={busy}
                      onClick={() => void runRemoveFromActive()}
                    >
                      Remove from {deleteAttachers.active_profile} instead
                    </button>
                  </>
                ) : null}
              </p>
            ) : null}
            {deleteAttacherCopy.pluginsLine ? (
              <p>
                Plugins:{" "}
                {owningPlugins.map((pluginName, index) => (
                  <span key={pluginName}>
                    {index > 0 ? ", " : null}
                    {onOpenOwningPlugin ? (
                      <button
                        type="button"
                        className="resource-detail-plugin-link"
                        onClick={() => {
                          closeDeleteConfirm();
                          onOpenOwningPlugin(pluginName);
                        }}
                      >
                        {pluginName}
                      </button>
                    ) : (
                      pluginName
                    )}
                  </span>
                ))}
              </p>
            ) : null}
            {deleteAttacherCopy.emptyLine ? (
              <p>{deleteAttacherCopy.emptyLine}</p>
            ) : null}
          </div>
        ) : null}
        {protectedLocations.length > 0 ? (
          <div className="resource-detail-protected">
            {protectedLocations.map((location) => (
              <div
                key={`${location.scope}:${location.path}`}
                className="resource-detail-protected-path"
              >
                <p className="resource-detail-protected-path-value">
                  Protected: <span className="mono">{tildeHomePath(location.path)}</span>
                </p>
                <PathAccessActions
                  path={location.path}
                  disabled={disabled || !baseUrl || loading}
                  opening={openingPath === location.path}
                  onReveal={(next) => void openContainedPath(next, true)}
                />
              </div>
            ))}
          </div>
        ) : null}
        <div className="resource-delete-disk-option">
          <div className="flex items-center gap-2">
            <Checkbox
              id={deleteDiskId}
              checked={deleteDiskChecked}
              disabled={busy || diskDeleteDisabled}
              onCheckedChange={(value) => {
                setDeleteDiskChecked(value === true);
                setDeleteForceChecked(false);
              }}
            />
            <Label htmlFor={deleteDiskId} className="font-normal">
              {RESOURCE_DELETE_DISK_LABEL}
            </Label>
          </div>
          {diskDeleteHint ? <p className="muted">{diskDeleteHint}</p> : null}
        </div>
        {deleteDiskChecked && deletePlanSummary ? (
          <div className="muted resource-delete-disk-plan">
            {deletePlanSummary.emptyMessage ? (
              <p>{deletePlanSummary.emptyMessage}</p>
            ) : null}
            {diskGroups.map((group) => (
              <div key={group.scope}>
                <p>
                  <strong>{group.label}</strong>
                </p>
                {group.locations.map((location) => (
                  <p key={`${location.scope}:${location.path}`}>
                    {deleteLocationActionLabel(location.action)}:{" "}
                    <span className="mono">{tildeHomePath(location.path)}</span>
                    {location.project_name ? ` (${location.project_name})` : ""}
                  </p>
                ))}
              </div>
            ))}
            {deletePlanSummary.confirmations.length > 0 ? (
              <div className="resource-detail-protected">
                <p>
                  <strong>Differs from library</strong>
                </p>
                {deletePlanSummary.confirmations.map((confirmation) => (
                  <p key={confirmation}>{confirmation}</p>
                ))}
                {deletePlan
                  ? confirmableDeleteLocations(deletePlan).map((location) => (
                      <div
                        key={`${location.scope}:${location.path}`}
                        className="resource-detail-protected-path"
                      >
                        <p className="mono resource-detail-protected-path-value">
                          {tildeHomePath(location.path)}
                        </p>
                        <PathAccessActions
                          path={location.path}
                          disabled={disabled || !baseUrl || loading}
                          opening={openingPath === location.path}
                          onReveal={(next) => void openContainedPath(next, true)}
                        />
                      </div>
                    ))
                  : null}
              </div>
            ) : null}
          </div>
        ) : null}
        {deleteDiskChecked && diskDeleteNeedsConfirm ? (
          <div className="flex items-center gap-2">
            <Checkbox
              id={deleteForceId}
              checked={deleteForceChecked}
              disabled={busy}
              onCheckedChange={(value) => setDeleteForceChecked(value === true)}
            />
            <Label htmlFor={deleteForceId} className="font-normal text-muted-foreground">
              {DISK_DELETE_CONFIRM_CHECKBOX_LABEL}
            </Label>
          </div>
        ) : null}
        {confirm === "delete" && actionError ? (
          <div className="banner error" role="alert">
            {actionError}
          </div>
        ) : null}
      </ConfirmDialog>
      <ConfirmDialog
        open={confirm === "overwrite" && detail !== null}
        title="Overwrite library definition?"
        description={
          detail
            ? `The install tree differs from the cached library copy of ${detail.type} "${detail.name}". Continuing overwrites the library definition.`
            : ""
        }
        confirmLabel="Overwrite"
        cancelLabel="Cancel"
        confirmBusy={busy}
        onConfirm={() => {
          setConfirm(null);
          void runSync("overwrite", false);
        }}
        onCancel={() => {
          if (!busy) {
            setConfirm(null);
          }
        }}
      />
      <AddToProfileDialog
        open={addProfileOpen}
        itemName={detail?.name ?? "skill"}
        profileNames={profileNames}
        profileName={profileName}
        busy={busy}
        onProfileChange={setProfileName}
        onConfirm={() => void runAddCodyncToProfile()}
        onCancel={() => {
          if (!busy) {
            setAddProfileOpen(false);
          }
        }}
      />
    </>
  );

  if (chrome === "pane" && Chrome && onBack) {
    return (
      <>
        <Chrome
          titleId={titleId}
          title={nameEditor}
          onBack={onBack}
          showBack={showBack}
          backDisabled={confirm !== null}
          actions={showPull || showSync || showDelete || showAddCodync ? actionButtons : null}
        >
          <div className="library-detail-body">{fields}</div>
        </Chrome>
        {confirms}
      </>
    );
  }

  return (
    <>
      <div className="resource-detail-header">
        <button
          ref={closeRef}
          type="button"
          className="icon-action"
          aria-label="Close resource details"
          title="Close resource details"
          onClick={onClose}
          disabled={busy}
        >
          <ArrowLeft size={16} aria-hidden />
        </button>
        <div className="resource-detail-heading">
          <div className="eyebrow">Resource</div>
          <h2 id={titleId}>{nameEditor}</h2>
        </div>
      </div>
      <div className="resource-detail-body">{fields}</div>
      {showPull || showSync || showDelete || showAddCodync ? (
        <div className="resource-detail-actions">{actionButtons}</div>
      ) : null}
      {confirms}
    </>
  );
}
