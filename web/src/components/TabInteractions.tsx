import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { ArrowLeft, ArrowLeftToLine, ArrowRight, ArrowRightToLine, Ellipsis } from "lucide-react";
import { useSuspendNativeBrowser } from "../stores/app";

export interface MenuAnchor {
  x: number;
  y: number;
  trigger: HTMLElement;
}

export function TabMenu({
  anchor,
  label,
  dismiss,
  children,
}: {
  anchor: MenuAnchor;
  label: string;
  dismiss: () => void;
  children: React.ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  useSuspendNativeBrowser(true);
  useLayoutEffect(() => {
    const menu = ref.current!;
    const position = () => {
      menu.style.left = `${Math.max(8, Math.min(anchor.x, innerWidth - menu.offsetWidth - 8))}px`;
      menu.style.top = `${Math.max(8, Math.min(anchor.y, innerHeight - menu.offsetHeight - 8))}px`;
    };
    position();
    menu.querySelector<HTMLButtonElement>("button:enabled")?.focus({ preventScroll: true });
    window.addEventListener("resize", position);
    return () => {
      window.removeEventListener("resize", position);
      if (menu.contains(document.activeElement)) anchor.trigger.focus({ preventScroll: true });
    };
  }, [anchor]);
  useEffect(() => {
    const outside = (e: Event) => {
      if (!ref.current?.contains(e.target as Node)) dismiss();
    };
    document.addEventListener("pointerdown", outside);
    document.addEventListener("focusin", outside);
    return () => {
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("focusin", outside);
    };
  }, [dismiss]);

  return createPortal(
    <div
      ref={ref}
      className="tab-menu desktop-no-drag fixed z-[120] overflow-y-auto overscroll-contain rounded-lg border p-1 text-[13px]"
      role="menu"
      aria-label={label}
      onClick={(e) => {
        if ((e.target as Element).closest("button")) dismiss();
      }}
      onKeyDown={(e) => {
        if (e.key === "Escape" || e.key === "Tab") {
          e.preventDefault();
          e.stopPropagation();
          dismiss();
          return;
        }
        const items = Array.from(e.currentTarget.querySelectorAll<HTMLButtonElement>("button:enabled"));
        const index = items.findIndex((item) => item === document.activeElement);
        const next = {
          ArrowDown: index + 1,
          ArrowUp: index - 1,
          ArrowRight: index + 1,
          ArrowLeft: index - 1,
          Home: 0,
          End: items.length - 1,
        }[e.key];
        if (next === undefined) return;
        e.preventDefault();
        e.stopPropagation();
        items[(next + items.length) % items.length].focus();
      }}
    >
      {children}
    </div>,
    document.body,
  );
}

export function MoreActions({ label, children }: { label: string; children: React.ReactNode }) {
  const [anchor, setAnchor] = useState<MenuAnchor | null>(null);
  return <>
    <button type="button" aria-haspopup="menu" aria-expanded={!!anchor} aria-label={label} title={label}
      className="inline-flex size-8 shrink-0 items-center justify-center rounded-md text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
      onClick={e => {
        const trigger = e.currentTarget;
        const rect = trigger.getBoundingClientRect();
        setAnchor({trigger, x: rect.left, y: rect.bottom + 4});
      }}>
      <Ellipsis size={16} />
    </button>
    {anchor && <TabMenu anchor={anchor} label={label} dismiss={() => setAnchor(null)}>{children}</TabMenu>}
  </>;
}

export function TabAction({
  children,
  onClick,
  disabled,
  title,
}: {
  children: React.ReactNode;
  onClick: () => void;
  disabled?: boolean;
  title?: string;
}) {
  return (
    <button
      type="button"
      role="menuitem"
      title={title}
      disabled={disabled}
      onClick={onClick}
      className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
    >
      {children}
    </button>
  );
}

// A callback ref also handles the file strip being mounted after a workspace is selected.
export function tabStripWheel(strip: HTMLDivElement | null) {
  if (!strip) return;
  const wheel = (e: WheelEvent) => {
    if (e.ctrlKey || strip.scrollWidth <= strip.clientWidth || Math.abs(e.deltaY) <= Math.abs(e.deltaX))
      return;
    strip.scrollLeft += e.deltaY;
    e.preventDefault();
  };
  strip.addEventListener("wheel", wheel, { passive: false });
  return () => strip.removeEventListener("wheel", wheel);
}

export function hiddenTabCount(strip: HTMLElement) {
  const bounds = strip.getBoundingClientRect();
  if (!bounds.width || !bounds.height) return 0;
  const column = getComputedStyle(strip).flexDirection === "column";
  let hidden = 0;
  for (const row of strip.children) {
    const rect = row.getBoundingClientRect();
    if (column ? rect.top < bounds.top - 1 || rect.bottom > bounds.bottom + 1
      : rect.left < bounds.left - 1 || rect.right > bounds.right + 1) hidden++;
  }
  return hidden;
}

function vertical(row: HTMLElement) {
  return getComputedStyle(row.parentElement!).flexDirection === "column";
}

// Pointer capture keeps internal moves separate from native file drops. Touch
// retains the browser's normal scrolling and uses the same menu for movement.
function beginDrag(
  e: React.PointerEvent<HTMLDivElement>,
  move: (target: string) => void,
  start?: () => void,
) {
  const row = e.currentTarget;
  const strip = row.parentElement!;
  const axisY = vertical(row);
  const { pointerId, clientX, clientY } = e;
  let dragging = false;
  let frame = 0;
  let marker: HTMLElement | undefined;
  let x = clientX,
    y = clientY;
  let target: string | undefined;
  const clearMarker = () => {
    if (marker) delete marker.dataset.insert;
    marker = undefined;
    target = undefined;
  };
  function preview() {
    cancelAnimationFrame(frame);
    clearMarker();
    const bounds = strip.getBoundingClientRect();
    if (x < bounds.left || x > bounds.right || y < bounds.top || y > bounds.bottom) return;
    const pos = axisY ? y : x;
    const before = pos - (axisY ? bounds.top : bounds.left);
    const after = (axisY ? bounds.bottom : bounds.right) - pos;
    const edge = Math.min(32, (before + after) / 4);
    const step = Math.ceil((edge - Math.min(before, after)) / 2) * (before < after ? -1 : 1);
    if (Math.min(before, after) < edge) {
      const scroll = axisY ? "scrollTop" : "scrollLeft";
      const old = strip[scroll];
      strip[scroll] += step;
      if (old !== strip[scroll]) frame = requestAnimationFrame(preview);
    }
    const peers = Array.from(strip.querySelectorAll<HTMLElement>("[data-tab-key]")).filter(
      (el) => el.dataset.pinned === row.dataset.pinned,
    );
    const source = peers.indexOf(row);
    if (source < 0) return;
    let index = peers.findIndex((el) => {
      const r = el.getBoundingClientRect();
      return pos < (axisY ? r.top + r.height / 2 : r.left + r.width / 2);
    });
    if (index < 0) index = peers.length;
    if (index > source) index--;
    marker = peers[index];
    marker.dataset.insert = index > source ? (axisY ? "bottom" : "right") : axisY ? "top" : "left";
    target = marker.dataset.tabKey;
  }
  function track(ev: PointerEvent) {
    if (ev.pointerId !== pointerId) return;
    x = ev.clientX;
    y = ev.clientY;
    if (!dragging) {
      if (Math.hypot(x - clientX, y - clientY) < 5) return;
      dragging = true;
      if (!row.isConnected) return cancel();
      row.setPointerCapture(pointerId);
      row.dataset.moving = "";
      start?.();
    }
    preview();
  }
  function finish(ev: PointerEvent) {
    if (ev.pointerId !== pointerId) return;
    if (dragging) track(ev);
    const drop = target;
    cancel();
    if (drop && drop !== row.dataset.tabKey) move(drop);
  }
  function escape(ev: KeyboardEvent) {
    if (ev.key !== "Escape") return;
    ev.preventDefault();
    ev.stopPropagation();
    cancel();
  }
  function cancel() {
    cancelAnimationFrame(frame);
    clearMarker();
    delete row.dataset.moving;
    window.removeEventListener("pointermove", track);
    window.removeEventListener("pointerup", finish);
    window.removeEventListener("pointercancel", cancel);
    window.removeEventListener("blur", cancel);
    window.removeEventListener("keydown", escape, true);
    row.removeEventListener("lostpointercapture", cancel);
  }
  window.addEventListener("pointermove", track);
  window.addEventListener("pointerup", finish);
  window.addEventListener("pointercancel", cancel);
  window.addEventListener("blur", cancel);
  window.addEventListener("keydown", escape, true);
  row.addEventListener("lostpointercapture", cancel);
  return cancel;
}

export function useTabStrip<K extends string>(
  keys: K[],
  move: (from: K, to: K) => void,
  pins: string[] = [],
  start?: () => void,
) {
  const [menu, setMenu] = useState<(MenuAnchor & { key: K; vertical: boolean }) | null>(null);
  const cancel = useRef<(() => void) | undefined>(undefined);
  useEffect(() => () => cancel.current?.(), []);
  const group = (key: K) => keys.filter((id) => pins.includes(key) === pins.includes(id));
  const moveTo = (row: HTMLElement, from: K, to: K) => {
    if (from === to) return;
    const focused = row.contains(document.activeElement) ? (document.activeElement as HTMLElement) : null;
    move(from, to);
    requestAnimationFrame(() => {
      if (document.activeElement === document.body) focused?.focus({ preventScroll: true });
      row.scrollIntoView({ inline: "nearest", block: "nearest" });
    });
  };
  const open = (key: K, row: HTMLElement, x: number, y: number) => {
    setMenu({ key, x, y, trigger: row.querySelector("button")!, vertical: vertical(row) });
  };
  const rowProps = (
    key: K,
  ): React.HTMLAttributes<HTMLDivElement> & Record<"data-tab-key" | "data-pinned", string> => ({
    "data-tab-key": key,
    "data-pinned": String(pins.includes(key)),
    onPointerDown(e) {
      if (!e.isPrimary || e.button !== 0 || e.ctrlKey || (e.target as Element).closest("[data-tab-action]"))
        return;
      if (e.pointerType === "touch") {
        const { currentTarget, clientX, clientY } = e;
        const timer = window.setTimeout(() => open(key, currentTarget, clientX, clientY), 500);
        cancel.current = () => window.clearTimeout(timer);
        return;
      }
      const row = e.currentTarget;
      cancel.current = beginDrag(e, (target) => moveTo(row, key, target as K), start);
    },
    onPointerMove(e) {
      if (e.pointerType === "touch") cancel.current?.();
    },
    onPointerUp(e) {
      if (e.pointerType === "touch") cancel.current?.();
    },
    onPointerCancel() {
      cancel.current?.();
    },
    onClickCapture(e) {
      if (menu?.key === key && e.detail) {
        e.preventDefault();
        e.stopPropagation();
      }
    },
    onContextMenu(e) {
      e.preventDefault();
      e.stopPropagation();
      cancel.current?.();
      open(key, e.currentTarget, e.clientX, e.clientY);
    },
    onKeyDown(e) {
      const row = e.currentTarget;
      if (e.key === "ContextMenu" || (e.shiftKey && e.key === "F10")) {
        e.preventDefault();
        const box = row.getBoundingClientRect();
        open(key, row, box.left, box.bottom);
      } else if (e.altKey && e.shiftKey && !e.metaKey && !e.ctrlKey) {
        const peers = group(key);
        const i = peers.indexOf(key);
        const to = {
          ArrowLeft: i - 1,
          ArrowRight: i + 1,
          ArrowUp: i - 1,
          ArrowDown: i + 1,
          Home: 0,
          End: peers.length - 1,
        }[e.key];
        if (to === undefined) return;
        e.preventDefault();
        e.stopPropagation();
        if (peers[to]) moveTo(row, key, peers[to]);
      }
    },
  });
  const more = (key: K, title: string) => (
    <button
      type="button"
      data-tab-action
      className="tab-more shrink-0 items-center justify-center rounded"
      aria-label={`更多操作 ${title}`}
      aria-haspopup="menu"
      aria-expanded={menu?.key === key}
      onClick={(e) => {
        const button = e.currentTarget;
        const rect = button.getBoundingClientRect();
        open(key, button.parentElement!, rect.left, rect.bottom);
      }}
    >
      <Ellipsis size={15} />
    </button>
  );
  const peers = menu ? group(menu.key) : [];
  const index = menu ? peers.indexOf(menu.key) : -1;
  const movement = menu && peers.length > 1 && (
    <div className="tab-moves grid grid-cols-4 gap-1 border-b pb-1 mb-1">
      {[
        { name: "移到最前", icon: ArrowLeftToLine, to: 0 },
        { name: menu.vertical ? "上移" : "左移", icon: ArrowLeft, to: index - 1 },
        { name: menu.vertical ? "下移" : "右移", icon: ArrowRight, to: index + 1 },
        { name: "移到最后", icon: ArrowRightToLine, to: peers.length - 1 },
      ].map(({ name, icon: Icon, to }) => (
        <button
          type="button"
          role="menuitem"
          key={name}
          className="flex flex-col items-center gap-1 rounded py-1 text-[11px] hover:bg-[var(--bg-hover)]"
          disabled={!peers[to] || to === index}
          onClick={() => moveTo(menu.trigger.parentElement!, menu.key, peers[to])}
        >
          <Icon size={15} className={menu.vertical ? "rotate-90" : ""} />
          {name}
        </button>
      ))}
    </div>
  );
  return { rowProps, more, menu: index >= 0 ? menu : null, dismiss: () => setMenu(null), movement };
}
