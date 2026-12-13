interface Praxis {
  shell(command: string): Promise<{
    exitCode: number; outputId: string;
  }>;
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
}
declare const praxis: Praxis;
