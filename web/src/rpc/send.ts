import { getActiveConnection } from "./active";
import { newClientMsgId, RpcError, type WsRpcClient } from "./client";
import type { RpcMethodMap } from "./types.generated";

type WriteMethod =
  "tasks/change" | "schedule/add" | "schedule/update" | "turn/start" | "inbox/queue" | "inbox/steer" | "inbox/redirect";

// Keep uncertain sends across reconnects and form remounts. The same session id on
// another host is another queue: its acknowledgement says nothing about this one.
const pendingSends = new Map<string, { payload: string; id: string }>();

export async function sendWithReceipt<M extends WriteMethod>(
  client: Pick<WsRpcClient, "call">,
  method: M,
  params: RpcMethodMap[M]["params"],
) {
  const key = JSON.stringify([
    getActiveConnection()?.key,
    "id" in params ? params.id : "session_id" in params ? params.session_id : undefined,
    method,
    "replaces" in params && params.replaces,
  ]);
  const payload = JSON.stringify(params);
  const previous = pendingSends.get(key);
  const send = previous?.payload === payload ? previous : { payload, id: newClientMsgId() };
  pendingSends.set(key, send);
  try {
    const result = await client.call(method, { ...params, client_msg_id: send.id });
    if (pendingSends.get(key) === send) pendingSends.delete(key);
    return result;
  } catch (err) {
    // A retry can reach the daemon while the first request is still running.
    if (err instanceof RpcError && err.dataCode !== "busy" && pendingSends.get(key) === send) {
      pendingSends.delete(key);
    }
    throw err;
  }
}
