import type {
  ConnectionProfile,
  DesktopDetectedTool,
  DesktopProfileKind,
  DesktopSettings,
  HubConnectOptions,
  HubConnectResult,
  HubState,
  PraxisHubBridge,
  ProfileInput,
  SshHostEntry,
} from "../shared/types";

declare global {
  interface Window {
    praxisHub: PraxisHubBridge;
  }
}

const hub = window.praxisHub;

let state: HubState | null = null;
let selectedKind: DesktopProfileKind = "ssh";
let editingProfile: ConnectionProfile | null = null;
let busy = false;
let settingsStatusTimer: number | null = null;

const el = {
  platformBadge: mustGet<HTMLSpanElement>("platform-badge"),
  errorBanner: mustGet<HTMLElement>("error-banner"),
  errorMessage: mustGet<HTMLParagraphElement>("error-message"),
  errorStderr: mustGet<HTMLPreElement>("error-stderr"),
  dismissErrorBtn: mustGet<HTMLButtonElement>("dismiss-error-btn"),
  localQuickCard: mustGet<HTMLElement>("local-quick-card"),
  quickLocalBtn: mustGet<HTMLButtonElement>("quick-local-btn"),
  quickLocalWs: mustGet<HTMLInputElement>("quick-local-ws"),
  quickLocalBrowse: mustGet<HTMLButtonElement>("quick-local-browse"),
  profilesList: mustGet<HTMLDivElement>("profiles-list"),
  newProfileBtn: mustGet<HTMLButtonElement>("new-profile-btn"),
  formTitle: mustGet<HTMLHeadingElement>("form-title"),
  cancelEditBtn: mustGet<HTMLButtonElement>("cancel-edit-btn"),
  profileForm: mustGet<HTMLFormElement>("profile-form"),
  formId: mustGet<HTMLInputElement>("form-id"),
  kindTabs: mustGet<HTMLDivElement>("kind-tabs"),
  sshSection: mustGet<HTMLDivElement>("ssh-section"),
  formSshHost: mustGet<HTMLInputElement>("form-ssh-host"),
  refreshSshBtn: mustGet<HTMLButtonElement>("refresh-ssh-btn"),
  sshChips: mustGet<HTMLDivElement>("ssh-chips"),
  sshWslNote: mustGet<HTMLParagraphElement>("ssh-wsl-note"),
  directSection: mustGet<HTMLDivElement>("direct-section"),
  formUrl: mustGet<HTMLInputElement>("form-url"),
  formToken: mustGet<HTMLInputElement>("form-token"),
  clearTokenRow: mustGet<HTMLDivElement>("clear-token-row"),
  formClearToken: mustGet<HTMLInputElement>("form-clear-token"),
  safeStorageWarning: mustGet<HTMLParagraphElement>("safestorage-warning"),
  formName: mustGet<HTMLInputElement>("form-name"),
  workspaceField: mustGet<HTMLDivElement>("workspace-field"),
  formWorkspace: mustGet<HTMLInputElement>("form-workspace"),
  formBrowseWs: mustGet<HTMLButtonElement>("form-browse-ws"),
  advancedDetails: mustGet<HTMLDetailsElement>("advanced-details"),
  formBinary: mustGet<HTMLInputElement>("form-binary"),
  formBrowseBin: mustGet<HTMLButtonElement>("form-browse-bin"),
  formError: mustGet<HTMLParagraphElement>("form-error"),
  saveOnlyBtn: mustGet<HTMLButtonElement>("save-only-btn"),
  saveConnectBtn: mustGet<HTMLButtonElement>("save-connect-btn"),
  settingsStatus: mustGet<HTMLSpanElement>("settings-status"),
  settingAutoConnect: mustGet<HTMLInputElement>("setting-auto-connect"),
  settingMinimizeTray: mustGet<HTMLInputElement>("setting-minimize-tray"),
  settingPreventSleep: mustGet<HTMLInputElement>("setting-prevent-sleep"),
  settingOpenLogin: mustGet<HTMLInputElement>("setting-open-login"),
  settingEditor: mustGet<HTMLSelectElement>("setting-editor"),
  settingTerminal: mustGet<HTMLSelectElement>("setting-terminal"),
  settingIdleHibernate: mustGet<HTMLSelectElement>("setting-idle-hibernate"),
  settingGlobalShortcut: mustGet<HTMLInputElement>("setting-global-shortcut"),
  saveShortcutBtn: mustGet<HTMLButtonElement>("save-shortcut-btn"),
};

function mustGet<T extends HTMLElement>(id: string): T {
  const node = document.getElementById(id);
  if (!node) throw new Error(`Missing element #${id}`);
  return node as T;
}

function setBusy(nextBusy: boolean, activeLabel?: string): void {
  busy = nextBusy;
  const buttons = document.querySelectorAll<HTMLButtonElement>("button");
  for (const btn of buttons) {
    btn.disabled = nextBusy;
  }
  el.quickLocalBtn.textContent =
    nextBusy && activeLabel === "local" ? "连接中…" : "连接本机";
  el.saveConnectBtn.textContent =
    nextBusy && activeLabel === "save-connect" ? "连接中…" : "保存并连接";
}

function showError(message: string, stderr?: string): void {
  el.errorMessage.textContent = message;
  if (stderr && stderr.trim()) {
    el.errorStderr.textContent = stderr.trim();
    el.errorStderr.classList.remove("hidden");
  } else {
    el.errorStderr.textContent = "";
    el.errorStderr.classList.add("hidden");
  }
  el.errorBanner.classList.remove("hidden");
}

function hideError(): void {
  el.errorBanner.classList.add("hidden");
  el.errorMessage.textContent = "";
  el.errorStderr.textContent = "";
}

function showFormError(msg: string): void {
  el.formError.textContent = msg;
  el.formError.classList.remove("hidden");
}

function clearFormError(): void {
  el.formError.textContent = "";
  el.formError.classList.add("hidden");
}

function platformLabel(platform: string): string {
  if (platform === "darwin") return "macOS";
  if (platform === "linux") return "Linux";
  if (platform === "win32") return "Windows";
  return platform;
}

function kindBadge(kind: DesktopProfileKind): { label: string; cls: string } {
  if (kind === "local") return { label: "本机", cls: "kind-local" };
  if (kind === "ssh") return { label: "SSH", cls: "kind-ssh" };
  return { label: "直连", cls: "kind-direct" };
}

function applyKindVisibility(kind: DesktopProfileKind): void {
  selectedKind = kind;
  const tabs = el.kindTabs.querySelectorAll<HTMLButtonElement>(".seg-btn");
  for (const tab of tabs) {
    tab.classList.toggle("active", tab.dataset.kind === kind);
  }
  el.sshSection.classList.toggle("hidden", kind !== "ssh");
  el.directSection.classList.toggle("hidden", kind !== "direct");
  el.workspaceField.classList.toggle("hidden", kind === "direct");
  el.advancedDetails.classList.toggle("hidden", kind === "direct");
}

function renderPlatformControls(): void {
  if (!state) return;
  document.documentElement.dataset.platform = state.platform;
  const isWin = state.platform === "win32";
  el.platformBadge.textContent = platformLabel(state.platform);
  el.localQuickCard.classList.toggle("hidden", isWin);

  const localTab = el.kindTabs.querySelector<HTMLButtonElement>(
    '[data-kind="local"]',
  );
  if (localTab) {
    localTab.classList.toggle("hidden", isWin);
  }
  el.sshWslNote.classList.toggle("hidden", !isWin);

  if (isWin && selectedKind === "local") {
    applyKindVisibility("ssh");
  }

  if (!state.safeStorageAvailable && state.safeStorageWarning) {
    el.safeStorageWarning.textContent = state.safeStorageWarning;
    el.safeStorageWarning.classList.remove("hidden");
    el.formToken.disabled = true;
    el.formToken.placeholder = "安全存储不可用，请在连接后通过 Web 登录页输入";
  } else {
    el.safeStorageWarning.classList.add("hidden");
    el.formToken.disabled = false;
    el.formToken.placeholder = editingProfile?.hasStoredToken
      ? "已加密保存（输入新 Token 可覆盖）"
      : "留空则在连接后于 Web 登录页输入";
  }
}

function renderSshChips(hosts: SshHostEntry[]): void {
  el.sshChips.innerHTML = "";
  if (hosts.length === 0) {
    const note = document.createElement("span");
    note.className = "hint";
    note.textContent = "未在 ~/.ssh/config 中发现可用 Host 别名";
    el.sshChips.appendChild(note);
    return;
  }
  for (const entry of hosts) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "ssh-chip mono";
    const meta = [entry.user, entry.hostName, entry.port ? `:${entry.port}` : ""]
      .filter(Boolean)
      .join("@")
      .replace("@:", ":");
    btn.textContent = entry.alias;
    if (meta && meta !== entry.alias) {
      btn.title = meta;
    }
    btn.addEventListener("click", () => {
      el.formSshHost.value = entry.alias;
      if (!el.formName.value.trim()) {
        el.formName.value = entry.alias;
      }
    });
    el.sshChips.appendChild(btn);
  }
}

function renderProfiles(): void {
  if (!state) return;
  el.profilesList.innerHTML = "";
  if (state.profiles.length === 0) {
    const empty = document.createElement("div");
    empty.className = "empty-state";
    empty.textContent = "暂无已保存的主机配置，可在右侧新建 SSH 或直连主机。";
    el.profilesList.appendChild(empty);
    return;
  }

  const activeIds = new Set(state.activeProfileIds);
  const hibernatedIds = new Set(state.hibernatedProfileIds ?? []);
  const memoryMap = state.profileMemoryMb ?? {};

  for (const profile of state.profiles) {
    const isActive = activeIds.has(profile.id);
    const isHibernated = !isActive && hibernatedIds.has(profile.id);
    const memoryMb = memoryMap[profile.id];

    const row = document.createElement("div");
    row.className = "profile-item";

    const main = document.createElement("div");
    main.className = "profile-main";

    const titleRow = document.createElement("div");
    titleRow.className = "profile-title-row";

    const badge = kindBadge(profile.kind);
    const badgeEl = document.createElement("span");
    badgeEl.className = `kind-tag ${badge.cls}`;
    badgeEl.textContent = badge.label;
    titleRow.appendChild(badgeEl);

    const nameEl = document.createElement("span");
    nameEl.className = "profile-name";
    nameEl.textContent = profile.name;
    titleRow.appendChild(nameEl);

    if (isActive) {
      const activeEl = document.createElement("span");
      activeEl.className = "active-tag";
      activeEl.textContent = "运行中";
      titleRow.appendChild(activeEl);

      if (typeof memoryMb === "number") {
        const memEl = document.createElement("span");
        memEl.className = "memory-tag mono";
        memEl.textContent = `${memoryMb} MB`;
        titleRow.appendChild(memEl);
      }
    } else if (isHibernated) {
      const hibEl = document.createElement("span");
      hibEl.className = "hibernated-tag";
      hibEl.textContent = "已休眠";
      titleRow.appendChild(hibEl);
    }

    if (profile.kind === "direct" && profile.hasStoredToken) {
      const tokEl = document.createElement("span");
      tokEl.className = "token-tag";
      tokEl.textContent = "已存凭据";
      titleRow.appendChild(tokEl);
    }

    const detail = document.createElement("div");
    detail.className = "profile-detail mono";
    const parts: string[] = [];
    if (profile.kind === "ssh" && profile.sshHost) {
      parts.push(profile.sshHost);
    } else if (profile.kind === "direct" && profile.url) {
      parts.push(profile.url);
    } else {
      parts.push("127.0.0.1");
    }
    if (profile.preferredPort) {
      parts.push(`:${profile.preferredPort}`);
    }
    if (profile.workspace) {
      parts.push(profile.workspace);
    }
    detail.textContent = parts.join(" · ");

    main.appendChild(titleRow);
    main.appendChild(detail);

    const actions = document.createElement("div");
    actions.className = "profile-actions";

    if (isActive) {
      const focusBtn = document.createElement("button");
      focusBtn.type = "button";
      focusBtn.className = "btn btn-primary btn-sm";
      focusBtn.textContent = "聚焦窗口";
      focusBtn.addEventListener("click", () => void handleFocusProfile(profile.id));
      actions.appendChild(focusBtn);

      const hibBtn = document.createElement("button");
      hibBtn.type = "button";
      hibBtn.className = "btn btn-secondary btn-sm";
      hibBtn.textContent = "休眠";
      hibBtn.addEventListener(
        "click",
        () => void handleHibernateProfile(profile.id),
      );
      actions.appendChild(hibBtn);
    } else if (isHibernated) {
      const wakeBtn = document.createElement("button");
      wakeBtn.type = "button";
      wakeBtn.className = "btn btn-primary btn-sm";
      wakeBtn.textContent = "唤醒";
      wakeBtn.addEventListener("click", () => void handleConnectProfile(profile.id));
      actions.appendChild(wakeBtn);
    } else {
      const connectBtn = document.createElement("button");
      connectBtn.type = "button";
      connectBtn.className = "btn btn-primary btn-sm";
      connectBtn.textContent = "连接";
      connectBtn.addEventListener("click", () => void handleConnectProfile(profile.id));
      actions.appendChild(connectBtn);

      const newWinBtn = document.createElement("button");
      newWinBtn.type = "button";
      newWinBtn.className = "btn btn-secondary btn-sm";
      newWinBtn.textContent = "新窗口";
      newWinBtn.addEventListener(
        "click",
        () =>
          void handleConnectProfile(profile.id, "connect", {
            newWindow: true,
          }),
      );
      actions.appendChild(newWinBtn);
    }

    const editBtn = document.createElement("button");
    editBtn.type = "button";
    editBtn.className = "btn btn-ghost btn-sm";
    editBtn.textContent = "编辑";
    editBtn.addEventListener("click", () => populateFormForEdit(profile));

    const delBtn = document.createElement("button");
    delBtn.type = "button";
    delBtn.className = "btn btn-danger-ghost btn-sm";
    delBtn.textContent = "删除";
    delBtn.addEventListener("click", () => void handleDeleteProfile(profile.id));

    actions.appendChild(editBtn);
    actions.appendChild(delBtn);

    row.appendChild(main);
    row.appendChild(actions);
    el.profilesList.appendChild(row);
  }
}

function populateToolSelect(
  select: HTMLSelectElement,
  tools: DesktopDetectedTool[],
  selectedValue: string,
  includeRemoteInfo: boolean,
): void {
  select.innerHTML = "";

  const autoOpt = document.createElement("option");
  autoOpt.value = "auto";
  autoOpt.textContent = "自动探测（默认）";
  select.appendChild(autoOpt);

  let matched = selectedValue === "auto" || !selectedValue;
  for (const tool of tools) {
    const opt = document.createElement("option");
    opt.value = tool.id;
    const avail = tool.available ? "可用" : "未安装";
    const remote = includeRemoteInfo
      ? tool.supportsSshRemote
        ? " · 支持 Remote-SSH"
        : " · 仅本机"
      : "";
    opt.textContent = `${tool.name} (${avail}${remote})`;
    select.appendChild(opt);
    if (tool.id === selectedValue) {
      matched = true;
    }
  }

  if (!matched && selectedValue) {
    const customOpt = document.createElement("option");
    customOpt.value = selectedValue;
    customOpt.textContent = selectedValue;
    select.appendChild(customOpt);
  }

  select.value = selectedValue || "auto";
}

function renderSettings(): void {
  if (!state) return;
  const s = state.settings;
  el.settingAutoConnect.checked = s.autoConnectLastProfile;
  el.settingMinimizeTray.checked = s.minimizeToTrayOnClose;
  el.settingPreventSleep.checked = s.preventSleepWhenBusy;
  el.settingOpenLogin.checked = s.openAtLogin;
  populateToolSelect(
    el.settingEditor,
    state.editors,
    s.preferredEditor,
    true,
  );
  populateToolSelect(
    el.settingTerminal,
    state.terminals,
    s.preferredTerminal,
    false,
  );
  const hibernateVal = String(s.idleHibernateMinutes ?? 0);
  const hasOption = Array.from(el.settingIdleHibernate.options).some(
    (opt) => opt.value === hibernateVal,
  );
  if (!hasOption) {
    const customOpt = document.createElement("option");
    customOpt.value = hibernateVal;
    customOpt.textContent = `${hibernateVal} 分钟`;
    el.settingIdleHibernate.appendChild(customOpt);
  }
  el.settingIdleHibernate.value = hibernateVal;
  if (document.activeElement !== el.settingGlobalShortcut) {
    el.settingGlobalShortcut.value = s.globalShortcut;
  }
}

function showSettingsStatus(text: string, isError = false): void {
  if (settingsStatusTimer !== null) {
    window.clearTimeout(settingsStatusTimer);
    settingsStatusTimer = null;
  }
  el.settingsStatus.textContent = text;
  el.settingsStatus.classList.remove("hidden", "is-error");
  if (isError) {
    el.settingsStatus.classList.add("is-error");
  }
  settingsStatusTimer = window.setTimeout(() => {
    el.settingsStatus.classList.add("hidden");
    el.settingsStatus.classList.remove("is-error");
    el.settingsStatus.textContent = "";
    settingsStatusTimer = null;
  }, 2400);
}

async function saveSettingsPatch(patch: Partial<DesktopSettings>): Promise<void> {
  try {
    const updated = await hub.updateSettings(patch);
    if (state) {
      state.settings = updated;
    }
    renderSettings();
    showSettingsStatus("已保存");
  } catch (err) {
    renderSettings();
    const message = err instanceof Error ? err.message : "保存设置失败";
    showSettingsStatus(message, true);
  }
}

function resetForm(): void {
  editingProfile = null;
  el.formId.value = "";
  el.formTitle.textContent = "新建连接配置";
  el.cancelEditBtn.classList.add("hidden");
  el.formName.value = "";
  el.formSshHost.value = "";
  el.formUrl.value = "";
  el.formToken.value = "";
  el.formClearToken.checked = false;
  el.clearTokenRow.classList.add("hidden");
  el.formWorkspace.value = "";
  el.formBinary.value = "";
  el.advancedDetails.open = false;
  clearFormError();
  applyKindVisibility("ssh");
  renderPlatformControls();
}

function populateFormForEdit(profile: ConnectionProfile): void {
  editingProfile = profile;
  el.formId.value = profile.id;
  el.formTitle.textContent = `编辑配置：${profile.name}`;
  el.cancelEditBtn.classList.remove("hidden");
  el.formName.value = profile.name;
  el.formSshHost.value = profile.sshHost ?? "";
  el.formUrl.value = profile.url ?? "";
  el.formToken.value = "";
  el.formClearToken.checked = false;
  el.clearTokenRow.classList.toggle(
    "hidden",
    !(profile.kind === "direct" && profile.hasStoredToken),
  );
  el.formWorkspace.value = profile.workspace ?? "";
  el.formBinary.value = profile.binaryPath ?? "";
  el.advancedDetails.open = Boolean(profile.binaryPath);
  clearFormError();
  applyKindVisibility(profile.kind);
  renderPlatformControls();
}

function collectFormInput(): ProfileInput {
  return {
    id: el.formId.value.trim() || undefined,
    name: el.formName.value,
    kind: selectedKind,
    sshHost: selectedKind === "ssh" ? el.formSshHost.value : undefined,
    url: selectedKind === "direct" ? el.formUrl.value : undefined,
    token:
      selectedKind === "direct" && !el.formToken.disabled
        ? el.formToken.value
        : undefined,
    clearToken:
      selectedKind === "direct" ? el.formClearToken.checked : undefined,
    workspace: selectedKind === "direct" ? undefined : el.formWorkspace.value,
    binaryPath: selectedKind === "direct" ? undefined : el.formBinary.value,
  };
}

async function handleSave(connectAfter: boolean): Promise<void> {
  if (busy) return;
  clearFormError();
  hideError();

  const input = collectFormInput();
  const res = await hub.saveProfile(input);
  if (!res.ok || !res.profile) {
    showFormError(res.error ?? "保存连接配置失败");
    return;
  }

  await reloadState();
  if (connectAfter) {
    await handleConnectProfile(res.profile.id, "save-connect");
  } else {
    resetForm();
  }
}

async function handleConnectProfile(
  id: string,
  activeLabel = "connect",
  opts?: HubConnectOptions,
): Promise<void> {
  if (busy) return;
  hideError();
  setBusy(true, activeLabel);
  try {
    const result: HubConnectResult = await hub.connectProfile(id, opts);
    await reloadState();
    if (!result.ok) {
      showError(result.error ?? "连接失败", result.stderr);
    }
  } finally {
    setBusy(false);
  }
}

async function handleFocusProfile(id: string): Promise<void> {
  if (busy) return;
  hideError();
  const focused = await hub.focusProfileWindow(id);
  if (!focused) {
    await reloadState();
  }
}

async function handleHibernateProfile(id: string): Promise<void> {
  if (busy) return;
  hideError();
  setBusy(true);
  try {
    const res = await hub.hibernateProfileWindow(id);
    await reloadState();
    if (!res.ok) {
      showError(res.error ?? "休眠窗口失败");
    }
  } finally {
    setBusy(false);
  }
}

async function handleDeleteProfile(id: string): Promise<void> {
  if (busy) return;
  await hub.deleteProfile(id);
  if (editingProfile?.id === id) {
    resetForm();
  }
  await reloadState();
}

async function reloadState(): Promise<void> {
  state = await hub.getState();
  renderPlatformControls();
  renderSshChips(state.sshHosts);
  renderProfiles();
  renderSettings();
  if (state.lastError) {
    showError(state.lastError.message, state.lastError.stderr);
  }
}

function wireEvents(): void {
  el.dismissErrorBtn.addEventListener("click", hideError);

  el.kindTabs.addEventListener("click", (event) => {
    const target = (event.target as HTMLElement).closest<HTMLButtonElement>(
      ".seg-btn",
    );
    if (!target) return;
    const kind = target.dataset.kind as DesktopProfileKind | undefined;
    if (kind === "local" || kind === "ssh" || kind === "direct") {
      applyKindVisibility(kind);
      clearFormError();
    }
  });

  el.quickLocalBrowse.addEventListener("click", async () => {
    const dir = await hub.pickDirectory();
    if (dir) el.quickLocalWs.value = dir;
  });

  el.quickLocalBtn.addEventListener("click", async (event) => {
    if (busy) return;
    hideError();
    setBusy(true, "local");
    try {
      const ws = el.quickLocalWs.value.trim() || undefined;
      const openNewWindow =
        event.metaKey ||
        event.ctrlKey ||
        (state !== null && state.activeProfileIds.length > 0);
      const res = await hub.quickConnectLocal(
        ws,
        openNewWindow ? { newWindow: true } : undefined,
      );
      await reloadState();
      if (!res.ok) {
        showError(res.error ?? "本机连接失败", res.stderr);
      }
    } finally {
      setBusy(false);
    }
  });

  el.formBrowseWs.addEventListener("click", async () => {
    const dir = await hub.pickDirectory();
    if (dir) el.formWorkspace.value = dir;
  });

  el.formBrowseBin.addEventListener("click", async () => {
    const file = await hub.pickBinary();
    if (file) el.formBinary.value = file;
  });

  el.refreshSshBtn.addEventListener("click", async () => {
    const hosts = await hub.refreshSshHosts();
    if (state) state.sshHosts = hosts;
    renderSshChips(hosts);
  });

  el.newProfileBtn.addEventListener("click", resetForm);
  el.cancelEditBtn.addEventListener("click", resetForm);

  el.profileForm.addEventListener("submit", (event) => {
    event.preventDefault();
    void handleSave(false);
  });

  el.saveConnectBtn.addEventListener("click", () => {
    void handleSave(true);
  });

  el.settingAutoConnect.addEventListener("change", () => {
    void saveSettingsPatch({
      autoConnectLastProfile: el.settingAutoConnect.checked,
    });
  });

  el.settingMinimizeTray.addEventListener("change", () => {
    void saveSettingsPatch({
      minimizeToTrayOnClose: el.settingMinimizeTray.checked,
    });
  });

  el.settingPreventSleep.addEventListener("change", () => {
    void saveSettingsPatch({
      preventSleepWhenBusy: el.settingPreventSleep.checked,
    });
  });

  el.settingOpenLogin.addEventListener("change", () => {
    void saveSettingsPatch({
      openAtLogin: el.settingOpenLogin.checked,
    });
  });

  el.settingEditor.addEventListener("change", () => {
    void saveSettingsPatch({ preferredEditor: el.settingEditor.value });
  });

  el.settingTerminal.addEventListener("change", () => {
    void saveSettingsPatch({ preferredTerminal: el.settingTerminal.value });
  });

  el.settingIdleHibernate.addEventListener("change", () => {
    const minutes = Number.parseInt(el.settingIdleHibernate.value, 10);
    void saveSettingsPatch({
      idleHibernateMinutes: Number.isFinite(minutes) ? minutes : 0,
    });
  });

  const commitGlobalShortcut = () => {
    const nextValue = el.settingGlobalShortcut.value.trim();
    if (state && nextValue === state.settings.globalShortcut) return;
    void saveSettingsPatch({ globalShortcut: nextValue });
  };

  el.settingGlobalShortcut.addEventListener("blur", commitGlobalShortcut);
  el.settingGlobalShortcut.addEventListener("keydown", (event) => {
    if (event.key === "Enter") {
      event.preventDefault();
      void saveSettingsPatch({
        globalShortcut: el.settingGlobalShortcut.value.trim(),
      });
    }
  });
  el.saveShortcutBtn.addEventListener("click", () => {
    void saveSettingsPatch({
      globalShortcut: el.settingGlobalShortcut.value.trim(),
    });
  });
}

wireEvents();
void reloadState();
