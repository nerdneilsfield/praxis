import React from "react";
import ReactDOM from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import "./styles/global.css";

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

export async function mountWorkbench() {
  const queryClient = new QueryClient({
    defaultOptions: {
      queries: {
        staleTime: 10_000,
        retry: 1,
        refetchOnWindowFocus: false,
      },
    },
  });
  await import("./App").then(({ App }) => {
    root.render(
      <React.StrictMode>
        <QueryClientProvider client={queryClient}>
          <App />
        </QueryClientProvider>
      </React.StrictMode>,
    );
  });
}
