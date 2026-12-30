import { useCallback, useMemo, useSyncExternalStore } from "react";
import { Star } from "lucide-react";
import { useConnection } from "../rpc/connection";
import { useAppStore } from "../stores/app";

// Match the connection namespace used by pinned apps, including Relay hosts.
const changes = new EventTarget();
export type ShelfItem = { id: string; name: string };
type Shelf<T> = { favorites: T[]; recent: T[] };

export function useToolShelf<T extends ShelfItem>(tool: string, workspace = "") {
  const { storage } = useConnection();
  const key = `praxis-tools:${tool}:${workspace}`;
  const snapshot = () => storage.getItem(key);
  const subscribe = useCallback(
    (notify: () => void) => {
      changes.addEventListener(key, notify);
      return () => changes.removeEventListener(key, notify);
    },
    [key],
  );
  const raw = useSyncExternalStore(subscribe, snapshot);
  function read(value: string | null): Shelf<T> {
    return value ? JSON.parse(value) : { favorites: [], recent: [] };
  }
  const shelf = useMemo(() => read(raw), [raw]);
  function save(items: Shelf<T>) {
    try {
      storage.setItem(key, JSON.stringify(items));
      changes.dispatchEvent(new Event(key));
    } catch {
      useAppStore.getState().pushToast("warn", "本机存储空间不足，未能保存工具设置");
    }
  }
  return {
    ...shelf,
    has: (id: string) => shelf.favorites.some((x) => x.id === id),
    favorite(item: T, enable = true, previousId = item.id) {
      const items = read(snapshot());
      const index = items.favorites.findIndex((x) => x.id === previousId);
      items.favorites = items.favorites.filter((x) => x.id !== item.id && x.id !== previousId);
      if (enable) items.favorites.splice(Math.max(0, index), 0, item);
      save(items);
    },
    move(from: number, to: number) {
      const items = read(snapshot());
      const [item] = items.favorites.splice(from, 1);
      items.favorites.splice(to, 0, item);
      save(items);
    },
    remember(item: T) {
      const items = read(snapshot());
      items.recent = [item, ...items.recent.filter((x) => x.id !== item.id)].slice(0, 8);
      save(items);
    },
    clearRecent() {
      save({ ...read(snapshot()), recent: [] });
    },
  };
}

export function FavoriteButton({
  name,
  active,
  onToggle,
  disabled,
}: {
  name: string;
  active: boolean;
  onToggle: () => void;
  disabled?: boolean;
}) {
  const label = `${active ? "取消收藏" : "收藏"} ${name}`;
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      aria-pressed={active}
      disabled={disabled}
      onClick={onToggle}
      className="inline-flex size-8 shrink-0 items-center justify-center rounded-md text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--accent)] disabled:opacity-40 aria-pressed:text-[var(--accent)]"
    >
      <Star size={15} fill={active ? "currentColor" : "none"} />
    </button>
  );
}

export function PresetPicker<T extends ShelfItem>({
  shelf,
  item,
  onPick,
  label,
}: {
  shelf: ReturnType<typeof useToolShelf<T>>;
  item: T | null;
  onPick: (value: T) => void;
  label: string;
}) {
  const recent = shelf.recent.filter((x) => !shelf.has(x.id));
  const active = !!item && shelf.has(item.id);
  return (
    <div className="flex min-w-0 items-center gap-1 text-xs">
      <select
        aria-label={label}
        value=""
        disabled={!shelf.favorites.length && !recent.length}
        className="h-8 min-w-0 flex-1 truncate rounded-md border border-[var(--border-subtle)] bg-[var(--bg-input)] px-2"
        onChange={(e) => {
          const next = [...shelf.favorites, ...recent].find((x) => x.id === e.target.value);
          if (next) onPick(next);
        }}
      >
        <option value="" disabled>
          {label} ·{" "}
          {shelf.favorites.length ? `收藏 ${shelf.favorites.length} 项` : recent.length ? "最近使用" : "点星标收藏"}
        </option>
        {shelf.favorites.length > 0 && (
          <optgroup label="我的收藏">
            {shelf.favorites.map((x) => (
              <option key={x.id} value={x.id}>
                {x.name}
              </option>
            ))}
          </optgroup>
        )}
        {recent.length > 0 && (
          <optgroup label="最近使用">
            {recent.map((x) => (
              <option key={x.id} value={x.id}>
                {x.name}
              </option>
            ))}
          </optgroup>
        )}
      </select>
      <FavoriteButton
        name={label}
        active={active}
        disabled={!item}
        onToggle={() => item && shelf.favorite(item, !active)}
      />
    </div>
  );
}
