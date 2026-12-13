interface Praxis {
  shell(command: string): Promise<{
    exitCode: number; outputId: string;
  }>;
  fs: {
    read(path: string, options?: {
      offset?: number; limit?: number;
    }): Promise<{
      path: string; text: string; offset: number; nextOffset: number;
      eof: boolean; truncated: boolean;
    }>;
    write(path: string, content: string, options?: {
      expected?: string;
    }): Promise<{
      path: string; created: boolean; bytes: number;
    }>;
    patch(path: string, edits: {
      oldText: string; newText: string;
    }[], options?: {
      expected?: string;
    }): Promise<{
      path: string; edits: number; bytes: number;
    }>;
  };
  search: {
    text(query: string, options?: {
      path?: string; glob?: string; limit?: number;
    }): Promise<{
      matches: {
        path: string; line: number; column: number; text: string;
      }[];
      truncated: boolean;
    }>;
    files(pattern: string, options?: {
      path?: string; limit?: number;
    }): Promise<{
      files: string[]; truncated: boolean;
    }>;
  };
  git: {
    status(): Promise<{
      text: string; truncated: boolean;
    }>;
    diff(options?: {
      path?: string;
    }): Promise<{
      text: string; truncated: boolean;
    }>;
  };
  process: {
    start(command: string): Promise<{
      taskId: string; outputId: string;
    }>;
    read(taskId: string, options?: {
      offset?: number; limit?: number;
    }): Promise<{
      text: string; nextOffset: number; eof: boolean;
      exitCode: number | null; running: boolean;
    }>;
    stop(taskId: string): Promise<{
      taskId: string; outputId: string; exitCode: number;
    }>;
  };
  output: {
    lines(id: string, opts: {
      contains?: string; limit: number;
    }): Promise<string[]>;
  };
  history: {
    read(after: number, limit: number): Promise<{
      seq: number; kind: string; text: string;
    }[]>;
  };
  agent: {
    delegate(prompt: string): Promise<string>;
  };
  skills: {
    list(): Promise<{
      name: string; description: string; scope: "global" | "project"; path: string;
    }[]>;
    read(name: string): Promise<{
      name: string; scope: "global" | "project"; path: string; text: string;
    }>;
  };
  mcp: {
    servers(): Promise<string[]>;
    tools(server: string): Promise<{
      name: string; description?: string;
      inputSchema: Record<string, unknown>;
      [key: string]: unknown;
    }[]>;
    call(server: string, tool: string, args?: Record<string, unknown>): Promise<unknown>;
  };
}
declare const praxis: Praxis;
