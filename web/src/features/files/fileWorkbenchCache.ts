import { isExternalWorkspacePath } from "../../utils/workspacePath";

export type FileViewMode = "preview" | "source" | "split" | "table" | "tree";
export type LineEnding = "\n" | "\r\n" | "mixed";

export interface MixedLineMeta {
  originalLines: string[];
  originalLineEndings: Array<"\n" | "\r\n" | "">;
  defaultEnding: "\n" | "\r\n";
}

export interface OpenFileTab {
  path: string;
  revision: string | null;
  editVersion?: number;
  mediaReloadNonce?: number;
  savedContent: string;
  content: string;
  lineEnding: LineEnding;
  mixedLineMeta?: MixedLineMeta;
  hasBom: boolean;
  isBinary: boolean;
  isLossyUtf8: boolean;
  truncatedInfo: { previewBytes: number; totalBytes: number | null } | null;
  mode: FileViewMode;
  imgZoom: number;
  logFilter: string;
  logFollow: boolean;
  conflictDiskContent: string | null;
  conflictDiskRev: string | null;
  externalChangedRev: string | null;
  dismissedExternalRev: string | null;
  autoRefreshedAt: number | null;
  pendingLine: number | null;
}

export function isTabReadOnly(tab: OpenFileTab): boolean {
  return (
    tab.isBinary ||
    tab.isLossyUtf8 ||
    Boolean(tab.truncatedInfo) ||
    isExternalWorkspacePath(tab.path)
  );
}

export function isTabDirty(tab: OpenFileTab): boolean {
  return !isTabReadOnly(tab) && tab.content !== tab.savedContent;
}

interface WorkspaceCacheEntry {
  tabs: OpenFileTab[];
  activePath: string | null;
}

export function fileWorkspaceKey(host: string, workspace: string): string {
  return workspace && `${host}\0${workspace}`;
}

// Preserve open file tabs & dirty buffers per workspace when toggling Drawer <-> Full-Screen Studio
export const workspaceTabCache = new Map<string, WorkspaceCacheEntry>();
export const mountedPanelDirty = new Map<symbol, boolean>();
const panelSnapshotsByWorkspace = new Map<string, Map<symbol, WorkspaceCacheEntry>>();
const dirtyTabsByWorkspace = new Map<string, Map<string, OpenFileTab>>();
const unsavedFileEditListeners = new Set<() => void>();
export interface WorkspaceFileSyncEvent {
  workspace: string;
  path: string;
  tab: OpenFileTab | null;
  editVersion: number;
  sourcePanelId?: symbol;
}
const workspaceFileSyncListeners = new Map<
  string,
  Set<(event: WorkspaceFileSyncEvent) => void>
>();
let beforeUnloadRegistered = false;
let lastDirtySetSignature = "";
let globalEditVersion = 0;

export function nextFileEditVersion(): number {
  globalEditVersion += 1;
  return globalEditVersion;
}

function emitWorkspaceFileSync(event: WorkspaceFileSyncEvent): void {
  const listeners = workspaceFileSyncListeners.get(event.workspace);
  if (!listeners || listeners.size === 0) return;
  for (const listener of Array.from(listeners)) {
    try {
      listener(event);
    } catch {
      // Ignore subscriber errors
    }
  }
}

export function subscribeWorkspaceFileSync(
  workspace: string,
  listener: (event: WorkspaceFileSyncEvent) => void,
): () => void {
  if (!workspace) return () => {};
  let listeners = workspaceFileSyncListeners.get(workspace);
  if (!listeners) {
    listeners = new Set();
    workspaceFileSyncListeners.set(workspace, listeners);
  }
  listeners.add(listener);
  return () => {
    const current = workspaceFileSyncListeners.get(workspace);
    if (!current) return;
    current.delete(listener);
    if (current.size === 0) {
      workspaceFileSyncListeners.delete(workspace);
    }
  };
}

function mergeTabCandidate(existing: OpenFileTab | undefined, candidate: OpenFileTab): OpenFileTab {
  if (!existing) return candidate;
  const candidateDirty = isTabDirty(candidate);
  const existingDirty = isTabDirty(existing);
  if (candidateDirty && !existingDirty) return candidate;
  if (!candidateDirty && existingDirty) return existing;
  return (candidate.editVersion ?? 0) >= (existing.editVersion ?? 0) ? candidate : existing;
}

function rebuildWorkspaceTabCache(
  workspace: string,
  preferredActivePath?: string | null,
): void {
  const panels = panelSnapshotsByWorkspace.get(workspace);
  const dirtyMap = dirtyTabsByWorkspace.get(workspace);
  const prevEntry = workspaceTabCache.get(workspace);

  const merged = new Map<string, OpenFileTab>();
  if (panels) {
    for (const snap of panels.values()) {
      for (const tab of snap.tabs) {
        merged.set(tab.path, mergeTabCandidate(merged.get(tab.path), tab));
      }
    }
  } else if (prevEntry) {
    for (const tab of prevEntry.tabs) {
      merged.set(tab.path, tab);
    }
  }

  if (dirtyMap) {
    for (const tab of dirtyMap.values()) {
      if (isTabDirty(tab)) {
        merged.set(tab.path, mergeTabCandidate(merged.get(tab.path), tab));
      }
    }
  }

  if (merged.size === 0 && (!panels || panels.size === 0)) {
    workspaceTabCache.delete(workspace);
    return;
  }

  const nextActivePath =
    preferredActivePath !== undefined
      ? preferredActivePath
      : (prevEntry?.activePath ?? null);
  workspaceTabCache.set(workspace, {
    tabs: Array.from(merged.values()),
    activePath: nextActivePath,
  });
}

function computeDirtySetSignature(): string {
  const seen = new Set<string>();
  for (const [ws, dirtyMap] of dirtyTabsByWorkspace.entries()) {
    for (const tab of dirtyMap.values()) {
      if (isTabDirty(tab)) {
        seen.add(`${ws}\0${tab.path}`);
      }
    }
  }
  for (const [ws, entry] of workspaceTabCache.entries()) {
    for (const tab of entry.tabs) {
      if (isTabDirty(tab)) {
        seen.add(`${ws}\0${tab.path}`);
      }
    }
  }
  const parts = Array.from(seen);
  if (parts.length === 0) {
    for (const isDirty of mountedPanelDirty.values()) {
      if (isDirty) {
        parts.push("__mounted__");
        break;
      }
    }
  }
  parts.sort();
  return parts.join("\n");
}

function computeHasAnyUnsavedFileEdits(): boolean {
  for (const dirtyMap of dirtyTabsByWorkspace.values()) {
    for (const tab of dirtyMap.values()) {
      if (isTabDirty(tab)) return true;
    }
  }
  for (const entry of workspaceTabCache.values()) {
    if (entry.tabs.some(isTabDirty)) return true;
  }
  for (const isDirty of mountedPanelDirty.values()) {
    if (isDirty) return true;
  }
  return false;
}

const handleGlobalBeforeUnload = (e: BeforeUnloadEvent) => {
  if (!computeHasAnyUnsavedFileEdits()) return;
  e.preventDefault();
  e.returnValue = "";
};

export function syncUnsavedFileEditsState(): void {
  const hasDirty = computeHasAnyUnsavedFileEdits();
  if (typeof window !== "undefined") {
    if (hasDirty && !beforeUnloadRegistered) {
      window.addEventListener("beforeunload", handleGlobalBeforeUnload);
      beforeUnloadRegistered = true;
    } else if (!hasDirty && beforeUnloadRegistered) {
      window.removeEventListener("beforeunload", handleGlobalBeforeUnload);
      beforeUnloadRegistered = false;
    }
  }
  const nextSig = computeDirtySetSignature();
  if (nextSig !== lastDirtySetSignature) {
    lastDirtySetSignature = nextSig;
    for (const listener of unsavedFileEditListeners) {
      try {
        listener();
      } catch {
        // Ignore subscriber errors
      }
    }
  }
}

export function upsertWorkspaceTabs(
  workspace: string,
  panelId: symbol,
  tabs: OpenFileTab[],
  activePath: string | null,
): void {
  if (!workspace) return;
  let panels = panelSnapshotsByWorkspace.get(workspace);
  if (!panels) {
    panels = new Map();
    panelSnapshotsByWorkspace.set(workspace, panels);
  }
  const prevSnap = panels.get(panelId);
  const prevByPath = new Map(prevSnap?.tabs.map((t) => [t.path, t]) ?? []);

  let dirtyMap = dirtyTabsByWorkspace.get(workspace);
  if (!dirtyMap) {
    dirtyMap = new Map();
    dirtyTabsByWorkspace.set(workspace, dirtyMap);
  }

  const syncEvents: WorkspaceFileSyncEvent[] = [];

  for (const tab of tabs) {
    const prevTab = prevByPath.get(tab.path);
    const existingDirty = dirtyMap.get(tab.path);
    const existingDirtyVersion = existingDirty?.editVersion ?? 0;
    const tabVersion = tab.editVersion ?? 0;
    const prevVersion = prevTab?.editVersion ?? 0;

    if (isTabDirty(tab)) {
      const changedInPanel =
        !prevSnap ||
        !prevTab ||
        tab.content !== prevTab.content ||
        tab.savedContent !== prevTab.savedContent ||
        !isTabDirty(prevTab) ||
        tabVersion !== prevVersion ||
        tab.revision !== prevTab.revision;

      if (changedInPanel) {
        if (!existingDirty || !isTabDirty(existingDirty) || tabVersion >= existingDirtyVersion) {
          const differsFromShared =
            !existingDirty ||
            !isTabDirty(existingDirty) ||
            existingDirty.content !== tab.content ||
            existingDirty.savedContent !== tab.savedContent ||
            existingDirtyVersion !== tabVersion ||
            existingDirty.revision !== tab.revision;
          dirtyMap.set(tab.path, tab);
          if (differsFromShared) {
            syncEvents.push({
              workspace,
              path: tab.path,
              tab,
              editVersion: tabVersion,
              sourcePanelId: panelId,
            });
          }
        }
      }
    } else if (prevTab && isTabDirty(prevTab)) {
      if (existingDirty && isTabDirty(existingDirty)) {
        if (prevVersion === existingDirtyVersion) {
          dirtyMap.delete(tab.path);
          syncEvents.push({
            workspace,
            path: tab.path,
            tab,
            editVersion: tabVersion,
            sourcePanelId: panelId,
          });
        }
      } else {
        syncEvents.push({
          workspace,
          path: tab.path,
          tab,
          editVersion: tabVersion,
          sourcePanelId: panelId,
        });
      }
    } else if (
      prevTab &&
      (!existingDirty || !isTabDirty(existingDirty)) &&
      (tabVersion > prevVersion ||
        tab.revision !== prevTab.revision ||
        tab.savedContent !== prevTab.savedContent)
    ) {
      syncEvents.push({
        workspace,
        path: tab.path,
        tab,
        editVersion: tabVersion,
        sourcePanelId: panelId,
      });
    }
  }

  if (dirtyMap.size === 0) {
    dirtyTabsByWorkspace.delete(workspace);
  }

  panels.set(panelId, { tabs, activePath });
  rebuildWorkspaceTabCache(workspace, activePath);
  for (const ev of syncEvents) {
    emitWorkspaceFileSync(ev);
  }
}

export function unregisterWorkspacePanel(workspace: string, panelId: symbol): void {
  if (!workspace) return;
  const panels = panelSnapshotsByWorkspace.get(workspace);
  if (!panels) return;
  panels.delete(panelId);
  if (panels.size === 0) {
    panelSnapshotsByWorkspace.delete(workspace);
    const prev = workspaceTabCache.get(workspace);
    const dirtyMap = dirtyTabsByWorkspace.get(workspace);
    if (prev || (dirtyMap && dirtyMap.size > 0)) {
      const merged = new Map<string, OpenFileTab>();
      for (const tab of prev?.tabs ?? []) {
        merged.set(tab.path, tab);
      }
      for (const tab of dirtyMap?.values() ?? []) {
        if (isTabDirty(tab)) {
          merged.set(tab.path, mergeTabCandidate(merged.get(tab.path), tab));
        }
      }
      workspaceTabCache.set(workspace, {
        tabs: Array.from(merged.values()),
        activePath: prev?.activePath ?? null,
      });
    }
    return;
  }
  rebuildWorkspaceTabCache(workspace);
}

export function clearWorkspaceDirtyTab(
  workspace: string,
  path: string,
  expectedVersion?: number,
  options?: { sourcePanelId?: symbol; skipSyncNotify?: boolean },
): boolean {
  if (!workspace || !path) return false;
  const dirtyMap = dirtyTabsByWorkspace.get(workspace);
  const existingDirty = dirtyMap?.get(path);
  const entry = workspaceTabCache.get(workspace);
  const cachedTab = entry?.tabs.find((t) => t.path === path);

  if (expectedVersion !== undefined) {
    const dirtyVer =
      existingDirty && isTabDirty(existingDirty) ? (existingDirty.editVersion ?? 0) : -1;
    const cachedVer = cachedTab && isTabDirty(cachedTab) ? (cachedTab.editVersion ?? 0) : -1;
    if (Math.max(dirtyVer, cachedVer) > expectedVersion) {
      return false;
    }
  }

  if (dirtyMap) {
    dirtyMap.delete(path);
    if (dirtyMap.size === 0) {
      dirtyTabsByWorkspace.delete(workspace);
    }
  }
  if (entry) {
    const hasMountedPanelWithTab = Array.from(
      panelSnapshotsByWorkspace.get(workspace)?.values() ?? [],
    ).some((snap) => snap.tabs.some((t) => t.path === path));
    const nextTabs = hasMountedPanelWithTab
      ? entry.tabs.map((t) =>
          t.path === path ? { ...t, content: t.savedContent } : t,
        )
      : entry.tabs.filter((t) => t.path !== path || !isTabDirty(t));
    workspaceTabCache.set(workspace, { ...entry, tabs: nextTabs });
  }
  syncUnsavedFileEditsState();
  if (!options?.skipSyncNotify) {
    emitWorkspaceFileSync({
      workspace,
      path,
      tab: null,
      editVersion: expectedVersion ?? 0,
      sourcePanelId: options?.sourcePanelId,
    });
  }
  return true;
}

export function getWorkspaceDirtyTab(workspace: string, path: string): OpenFileTab | null {
  if (!workspace || !path) return null;
  const dirty = dirtyTabsByWorkspace.get(workspace)?.get(path);
  if (dirty && isTabDirty(dirty)) return dirty;
  const cached = workspaceTabCache.get(workspace)?.tabs.find((t) => t.path === path);
  if (cached && isTabDirty(cached)) return cached;
  return null;
}

export function hasUnsavedFileEditsForWorkspace(workspace: string): boolean {
  if (!workspace) return false;
  const dirtyMap = dirtyTabsByWorkspace.get(workspace);
  if (dirtyMap) {
    for (const tab of dirtyMap.values()) {
      if (isTabDirty(tab)) return true;
    }
  }
  const entry = workspaceTabCache.get(workspace);
  if (entry && entry.tabs.some(isTabDirty)) return true;
  return false;
}

export function hasAnyUnsavedFileEdits(): boolean {
  return computeHasAnyUnsavedFileEdits();
}

export function subscribeUnsavedFileEdits(listener: () => void): () => void {
  unsavedFileEditListeners.add(listener);
  return () => {
    unsavedFileEditListeners.delete(listener);
  };
}

export function clearWorkspaceTabCache(workspace: string): void {
  workspaceTabCache.delete(workspace);
  dirtyTabsByWorkspace.delete(workspace);
  panelSnapshotsByWorkspace.delete(workspace);
  syncUnsavedFileEditsState();
}
