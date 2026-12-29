import { type ReactNode, useEffect, useRef, useState, lazy, Suspense } from "react";
import { Bot, ClipboardList, MessageSquare, QrCode, Server, X } from "lucide-react";
import { useSuspendNativeBrowser } from "../stores/app";
import { HankoMark } from "./HankoMark";
import { PairDevices } from "./PairDevices";

const Tasks = lazy(() => import("../features/tasks/Tasks"));
const Decisions = lazy(() => import("../features/decisions/DecisionPanel").then(m => ({ default: m.DecisionPanel })));

function Inbox({ close }: { close(): void }) {
  const [tasks,setTasks] = useState(false);
  const dialog = useRef<HTMLDialogElement>(null);
  useSuspendNativeBrowser(true);
  useEffect(() => { dialog.current?.showModal(); }, []);
  return <dialog ref={dialog} onCancel={close} aria-label="统一待办"
    className="m-auto max-h-[85dvh] w-[min(96vw,76rem)] overflow-auto rounded-xl bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-xl backdrop:bg-black/35">
    <header className="sticky top-0 z-10 flex items-center justify-between bg-[var(--bg-surface)] border-b border-[var(--border-subtle)] px-4 py-2">
      <div className="flex gap-3 font-semibold text-sm">
        <button className="py-2 aria-pressed:text-[var(--signal)]" aria-pressed={!tasks} onClick={()=>setTasks(false)}>待处理</button>
        <button className="py-2 aria-pressed:text-[var(--signal)]" aria-pressed={tasks} onClick={()=>setTasks(true)}>共享任务</button>
      </div>
      <button className="p-2" aria-label="关闭待办" onClick={close}><X size={16}/></button>
    </header>
    <Suspense fallback="正在加载…">{tasks?<Tasks/>:<Decisions onNavigate={close} />}</Suspense>
  </dialog>;
}

export function PairAction({host, gateway}: {host: string; gateway: boolean}) {
  const [open, setOpen] = useState(false);
  return <>
    <button className="pair-action" aria-label="配对" title="配对设备" onClick={() => setOpen(true)}><QrCode size={16}/></button>
    {open && <PairDevices host={host} gateway={gateway} onClose={() => setOpen(false)} />}
  </>;
}

export function WorkbenchNav({ bots, host, count, gateway, openHub, onChat, chrome, children }: {
  bots: boolean; host: string; count: number; gateway: boolean; openHub?: () => void; onChat(): void; chrome: string; children?: ReactNode;
}) {
  const [inbox, setInbox] = useState(false);
  return <>
    <header aria-label="工作台" className={`workbench-nav relative z-10 flex shrink-0 flex-wrap items-center gap-1 border-b border-[var(--border-subtle)] bg-[var(--bg-shell)] text-xs text-[var(--text-secondary)] ${chrome}`}>
      {bots && <a href="#" onClick={onChat} className="inline-flex items-center gap-1 px-2"><MessageSquare size={15}/>Chat</a>}
      <div className={`host-name flex min-w-0 items-center gap-1.5 ${bots ? "mr-auto" : ""}`}>
        <HankoMark size={18} className="hidden shrink-0 lg:block" />
        {openHub ? <button className="flex min-w-0 items-center gap-1 hover:text-[var(--signal)]" title={`连接中心 · ${host}`} onClick={openHub}><Server size={14} className="shrink-0 lg:hidden"/><bdi className="truncate">{host}</bdi></button>
          : <bdi className="truncate" title={host}>{host}</bdi>}
      </div>
      {children}
      <a href="#/bots" aria-label="Bots" title="Bots" aria-current={bots ? "page" : undefined} className={bots ? "bots-entry inline-flex" : "bots-entry inline-flex lg:hidden"}><Bot size={17}/><span className="hidden xl:inline">Bots</span></a>
      <button onClick={() => setInbox(true)} title="统一待办" aria-label={count ? `统一待办，${count} 项` : "统一待办"}>
        <ClipboardList size={16}/>
        {count > 0 && <b className="tabular text-[var(--warn)]">{count > 99 ? "99+" : count}</b>}
      </button>
      {bots && <PairAction host={host} gateway={gateway} />}
    </header>
    {inbox && <Inbox close={() => setInbox(false)}/>}
  </>;
}
