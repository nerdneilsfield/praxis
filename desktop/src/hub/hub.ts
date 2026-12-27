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
  quickRelayUrl: mustGet<HTMLInputElement>("quick-relay-url"),
  quickRelayOpen: mustGet<HTMLButtonElement>("quick-relay-open"),
  tileWindowsBtn: mustGet<HTMLButtonElement>("tile-windows-btn"),
  profilesList: mustGet<HTMLDivElement>("profiles-list"),
  newProfileBtn: mustGet<HTMLButtonElement>("new-profile-btn"),
  formTitle: mustGet<HTMLHeadingElement>("form-title"),
  cancelEditBtn: mustGet<HTMLButtonElement>("cancel-edit-btn"),
  editLiveNote: mustGet<HTMLParagraphElement>("edit-live-note"),
  profileForm: mustGet<HTMLFormElement>("profile-form"),
  formId: mustGet<HTMLInputElement>("form-id"),
  kindTabs: mustGet<HTMLDivElement>("kind-tabs"),
  sshSection: mustGet<HTMLDivElement>("ssh-section"),
  formSshHost: mustGet<HTMLInputElement>("form-ssh-host"),
  refreshSshBtn: mustGet<HTMLButtonElement>("refresh-ssh-btn"),
  sshChips: mustGet<HTMLDivElement>("ssh-chips"),
  sshWslNote: mustGet<HTMLParagraphElement>("ssh-wsl-note"),
  directSection: mustGet<HTMLDivElement>("direct-section"),
  relaySection: mustGet<HTMLDivElement>("relay-section"),
  formRelayUrl: mustGet<HTMLInputElement>("form-relay-url"),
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
  if (kind === "relay") return { label: "Relay", cls: "kind-relay" };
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
  el.relaySection.classList.toggle("hidden", kind !== "relay");
  el.workspaceField.classList.toggle("hidden", kind !== "local" && kind !== "ssh");
  el.advancedDetails.classList.toggle("hidden", kind !== "local" && kind !== "ssh");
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
    } else if ((profile.kind === "direct" || profile.kind === "relay") && profile.url) {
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
      focusBtn.textContent = "切换";
      focusBtn.title = "切换并聚焦此主机窗口";
      focusBtn.addEventListener("click", () => void handleFocusProfile(profile.id));
      actions.appendChild(focusBtn);

      const tileBtn = document.createElement("button");
      tileBtn.type = "button";
      tileBtn.className = "btn btn-secondary btn-sm";
      tileBtn.textContent = "并排";
      tileBtn.title = "与最近另一台运行中的主机左右并排，保留各自草稿";
      tileBtn.addEventListener("click", () => void handleTileActive(profile.id));
      actions.appendChild(tileBtn);

      if (profile.kind !== "relay") {
        const hibBtn = document.createElement("button");
        hibBtn.type = "button";
        hibBtn.className = "btn btn-secondary btn-sm";
        hibBtn.textContent = "休眠";
        hibBtn.addEventListener(
          "click",
          () => void handleHibernateProfile(profile.id),
        );
        actions.appendChild(hibBtn);
      }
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

      if (profile.kind !== "relay") {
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

      const sideBtn = document.createElement("button");
      sideBtn.type = "button";
      sideBtn.className = "btn btn-secondary btn-sm";
      sideBtn.textContent = "并排打开";
      sideBtn.title = "在另一主机窗口旁并排打开此主机";
      sideBtn.addEventListener(
        "click",
        () =>
          void handleConnectProfile(profile.id, "connect", {
            newWindow: true,
            sideBySide: true,
          }),
      );
      actions.appendChild(sideBtn);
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
  el.editLiveNote.classList.add("hidden");
  el.formName.value = "";
  el.formSshHost.value = "";
  el.formUrl.value = "";
  el.formRelayUrl.value = "";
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
  el.editLiveNote.classList.remove("hidden");
  el.formName.value = profile.name;
  el.formSshHost.value = profile.sshHost ?? "";
  el.formUrl.value = profile.kind === "direct" ? (profile.url ?? "") : "";
  el.formRelayUrl.value = profile.kind === "relay" ? (profile.url ?? "") : "";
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
  const relay = selectedKind === "relay";
  return {
    id: el.formId.value.trim() || undefined,
    name: el.formName.value,
    kind: selectedKind,
    sshHost: selectedKind === "ssh" ? el.formSshHost.value : undefined,
    url: relay
      ? el.formRelayUrl.value
      : selectedKind === "direct"
        ? el.formUrl.value
        : undefined,
    token:
      selectedKind === "direct" && !el.formToken.disabled
        ? el.formToken.value
        : undefined,
    clearToken:
      selectedKind === "direct" ? el.formClearToken.checked : undefined,
    workspace:
      selectedKind === "local" || selectedKind === "ssh"
        ? el.formWorkspace.value
        : undefined,
    binaryPath:
      selectedKind === "local" || selectedKind === "ssh"
        ? el.formBinary.value
        : undefined,
  };
}

function relayInviteInputError(raw: string): string | null {
  const value = raw.trim();
  if (!value) return "请填写 Relay / Hosted 邀请链接";
  if (/[\x00-\x1f\x7f]/.test(value)) return "Relay 地址不能包含控制字符";
  let parsed: URL;
  try {
    parsed = new URL(value);
  } catch {
    return "邀请链接格式无效，请输入完整的 https:// 地址";
  }
  if (parsed.username !== "" || parsed.password !== "") {
    return "禁止在 Relay 地址中内嵌用户名或密码";
  }
  const loopback =
    parsed.hostname === "localhost" ||
    parsed.hostname === "127.0.0.1" ||
    parsed.hostname === "[::1]";
  if (parsed.protocol !== "https:" && !(parsed.protocol === "http:" && loopback)) {
    return "远端 Relay / Hosted 地址必须使用 https://";
  }
  if (!value.includes("#") || value.indexOf("#") === value.length - 1) {
    return "邀请链接缺少配对片段，无法打开一次性邀请";
  }
  return null;
}

function sanitizedRelayBase(raw: string): string | null {
  try {
    const parsed = new URL(raw.trim());
    parsed.hash = "";
    return parsed.toString();
  } catch {
    return null;
  }
}

function findRelayProfileByUrl(raw: string): ConnectionProfile | undefined {
  const base = sanitizedRelayBase(raw);
  if (!base || !state) return undefined;
  return state.profiles.find(
    (profile) => profile.kind === "relay" && profile.url === base,
  );
}

async function handleSave(connectAfter: boolean): Promise<void> {
  if (busy) return;
  clearFormError();
  hideError();

  const input = collectFormInput();
  const rawUrl = input.url ?? "";
  const invite = input.kind === "relay" && rawUrl.includes("#");
  if (invite) {
    const validation = relayInviteInputError(rawUrl);
    if (validation) {
      showFormError(validation);
      return;
    }
    // Save the sanitized base profile first so the invite pairs inside that
    // profile's persistent isolated partition; roll back a newly created
    // profile if the invite window fails to open.
    const saved = await hub.saveProfile(input);
    if (!saved.ok || !saved.profile) {
      showFormError(saved.error ?? "保存 Relay 基础配置失败");
      return;
    }
    const inviteRes = await hub.openRelayInvite({
      url: rawUrl,
      name: saved.profile.name,
      profileId: saved.profile.id,
    });
    if (!inviteRes.ok) {
      if (!input.id) {
        await hub.deleteProfile(saved.profile.id);
      }
      await reloadState();
      showFormError(inviteRes.error ?? "打开 Relay 邀请失败");
      return;
    }
    await reloadState();
    resetForm();
    return;
  }
  const res = await hub.saveProfile(input);
  if (!res.ok || !res.profile) {
    if (res.profile) await reloadState();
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

async function handleTileActive(id: string): Promise<void> {
  if (busy) return;
  hideError();
  const ok = await hub.tileProfileWindows(id);
  if (!ok) {
    showError("需要另一台运行中的主机窗口才能并排显示。可先打开另一台主机，或使用「并排打开」。");
  }
}

async function handleQuickRelay(): Promise<void> {
  if (busy) return;
  const raw = el.quickRelayUrl.value.trim();
  if (!raw) {
    showError("请粘贴 Hosted 邀请链接或已配对地址。");
    return;
  }
  hideError();
  if (raw.includes("#")) {
    const validation = relayInviteInputError(raw);
    if (validation) {
      showError(validation);
      return;
    }
  }
  setBusy(true, "relay");
  try {
    const existing = findRelayProfileByUrl(raw);
    if (raw.includes("#")) {
      let profileId = existing?.id ?? "";
      let created = false;
      if (!profileId) {
        const saved = await hub.saveProfile({ name: "", kind: "relay", url: raw });
        if (!saved.ok || !saved.profile) {
          showError(saved.error ?? "保存 Relay 基础配置失败");
          return;
        }
        profileId = saved.profile.id;
        created = true;
      }
      const res = await hub.openRelayInvite({
        url: raw,
        name: existing?.name,
        profileId,
      });
      if (!res.ok) {
        if (created) {
          await hub.deleteProfile(profileId);
        }
        await reloadState();
        showError(res.error ?? "打开 Relay 邀请失败", res.stderr);
        return;
      }
      await reloadState();
      el.quickRelayUrl.value = "";
      return;
    }
    let profile = existing;
    if (!profile) {
      const saved = await hub.saveProfile({ name: "", kind: "relay", url: raw });
      if (!saved.ok || !saved.profile) {
        showError(saved.error ?? "保存 Relay 地址失败");
        return;
      }
      profile = saved.profile;
    }
    await reloadState();
    const res = await hub.connectProfile(profile.id);
    await reloadState();
    if (!res.ok) {
      showError(res.error ?? "连接 Relay 主机失败", res.stderr);
    } else {
      el.quickRelayUrl.value = "";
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
  hideError();
  const result = await hub.deleteProfile(id);
  if (!result.ok) {
    showError(result.error ?? "删除连接配置失败");
    await reloadState();
    return;
  }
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
    if (
      kind === "local" ||
      kind === "ssh" ||
      kind === "direct" ||
      kind === "relay"
    ) {
      applyKindVisibility(kind);
      clearFormError();
    }
  });

  el.quickRelayOpen.addEventListener("click", () => void handleQuickRelay());
  el.quickRelayUrl.addEventListener("keydown", (event) => {
    if (event.key === "Enter") {
      event.preventDefault();
      void handleQuickRelay();
    }
  });

  el.tileWindowsBtn.addEventListener("click", () => {
    void handleTileActive("");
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
