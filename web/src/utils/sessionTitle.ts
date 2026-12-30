import type { SessionSummary } from "../rpc/types.generated";

export function sessionTitle(session: SessionSummary) {
  return (session.manual_name && session.name) || session.title || session.name || session.session_id.slice(0, 8);
}

export function secondaryTitle(session: SessionSummary) {
  if (session.name && session.title && session.name !== session.title) {
    return session.manual_name ? session.title : session.name;
  }
}
