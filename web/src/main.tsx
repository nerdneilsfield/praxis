import React from "react";
import ReactDOM from "react-dom/client";
import { QueryClientProvider } from "@tanstack/react-query";
import "./styles/global.css";
import { getActiveConnection } from "./rpc/active";
import { browserStorage, openConnection, useActiveConnection } from "./rpc/connection";

const root = ReactDOM.createRoot(document.getElementById("root")!);

if (import.meta.env.VITE_PRAXIS_HOSTED === "1") {
  document.title = "Praxis Relay";
  let generation = 0;
  const openRelay = async () => {
    const current = ++generation;
    const offer = new URLSearchParams(location.hash.slice(1)).get("offer");
    if (offer !== null) history.replaceState(null, "", "/");
    const { default: RelayApp } = await import("./relay/App");
    if (current === generation) root.render(<RelayApp key={current} offer={offer} mountWorkbench={mountWorkbench} />);
  };
  void openRelay();
  window.addEventListener("hashchange", () => {
    new URLSearchParams(location.hash.slice(1)).has("offer") && location.reload();
  });
} else {
  void mountWorkbench();
}

function Workbench({ App }: { App: React.FC }) {
  const conn = useActiveConnection();
  if (!conn) {
    return (
      <main style={{ padding: 24 }}>
        <p>没有打开的连接。</p>
        <button onClick={() => location.reload()}>重新连接</button>
      </main>
    );
  }
  return (
    <React.StrictMode>
      <QueryClientProvider client={conn.queryClient}>
        {/* A different instance is a different host: remount so every subscription rebinds. */}
        <App key={conn.generation} />
      </QueryClientProvider>
    </React.StrictMode>
  );
}

export async function mountWorkbench() {
  // Hosted pages open their host before mounting; a local page has exactly one.
  if (!getActiveConnection()) openConnection({ key: "local", storage: browserStorage() });
  const { App } = await import("./App");
  root.render(<Workbench App={App} />);
}
