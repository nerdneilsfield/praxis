// Set once by the hosted workspace before mounting its UI. Direct hosts use ordinary URLs.
let frameId = "";
export function bindWorkspaceFrame(id: string) {
  frameId = id;
}
export function workspaceUrl(path: string) {
  if (!frameId || !path.startsWith("/api/")) return path;
  const url = new URL(path, location.origin);
  url.searchParams.set("__praxis_frame", frameId);
  return url.pathname + url.search + url.hash;
}
