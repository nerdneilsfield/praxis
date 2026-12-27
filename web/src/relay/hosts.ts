import { base64ToBytes } from "../utils/base64";
import type { Host, Offer } from "./transport";

export function parseOffer(fragment: string): Offer {
  const bytes = base64ToBytes(fragment.replaceAll("-", "+").replaceAll("_", "/"));
  const { v, relay, down, route, key, invite, name } = JSON.parse(new TextDecoder().decode(bytes));
  if (
    v !== 2 ||
    ![relay, route, key, invite, name].every((s) => typeof s === "string" && s) ||
    (down !== undefined && (typeof down !== "string" || !down))
  ) {
    throw new Error("邀请格式无效");
  }
  return { v, relay, down, route, key, invite, name };
}

// Wait for commit before publishing the bookmark. IndexedDB clones the non-extractable device keys.
function hosts<T>(mode: IDBTransactionMode, action: (store: IDBObjectStore) => IDBRequest<T>) {
  return new Promise<T>((resolve, reject) => {
    const open = indexedDB.open("praxis-owners", 1);
    open.onupgradeneeded = () => open.result.createObjectStore("hosts", { keyPath: "alias" });
    open.onerror = () => reject(open.error);
    open.onsuccess = () => {
      const db = open.result;
      try {
        const tx = db.transaction("hosts", mode);
        const request = action(tx.objectStore("hosts"));
        tx.oncomplete = () => resolve(request.result);
        tx.onabort = () => reject(tx.error);
      } catch (error) {
        reject(error);
      } finally {
        db.close();
      }
    };
  });
}

export const listHosts = () => hosts<Host[]>("readonly", (store) => store.getAll());
export const getHost = (alias: string) => hosts<Host | undefined>("readonly", (store) => store.get(alias));
export const forgetHost = (alias: string) => hosts("readwrite", (store) => store.delete(alias));
export const saveHost = ({ alias, relay, down, route, key, name, device, pqRoot }: Host) =>
  hosts("readwrite", (store) => store.add({ alias, relay, down, route, key, name, device, pqRoot }));

export function renameHost(alias: string, name: string) {
  return hosts("readwrite", store => {
    const request = store.openCursor(alias);
    request.onsuccess = () => {
      const cursor = request.result;
      if (cursor) cursor.update({ ...cursor.value, name });
      else store.transaction.abort();
    };
    return request;
  });
}

export async function editHostName(host: Pick<Host, "alias" | "name">) {
  const name = prompt("此浏览器中的主机显示名", host.name)?.trim();
  if (!name || name === host.name) return;
  try {
    await renameHost(host.alias, name);
    return name;
  } catch {
    alert("无法更新书签，请检查配对记录和浏览器存储权限。");
  }
}
