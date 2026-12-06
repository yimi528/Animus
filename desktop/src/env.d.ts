export interface DiskUiPluginPack {
  id: string;
  name: string;
  description?: string;
  author?: string;
  version?: string;
  styleCss?: string;
  widgetCode?: string;
}

export interface IpcApiResponse {
  status: number;
  statusText: string;
  headers: Record<string, string>;
  bodyText: string;
}

export interface IpcApiStreamEvent {
  type: "chunk" | "end" | "error";
  streamId: string;
  chunk?: Uint8Array;
  message?: string;
}

declare global {
  interface Window {
    animusDesktop?: {
      apiUrl: string;
      platform: string;
      listUserUiPlugins: () => Promise<DiskUiPluginPack[]>;
      importUiPlugin: () => Promise<{
        cancelled: boolean;
        importedId?: string;
        plugins: DiskUiPluginPack[];
      }>;
      removeUserUiPlugin: (id: string) => Promise<DiskUiPluginPack[]>;
      pickFiles: () => Promise<string[]>;
      pickFolder?: () => Promise<string | null>;
      getPathForFile: (file: File) => string;
      apiRequest?: (req: {
        path: string;
        method?: string;
        headers?: Record<string, string>;
        body?: string;
      }) => Promise<IpcApiResponse>;
      apiStreamOpen?: (req: {
        streamId: string;
        path: string;
        method?: string;
        headers?: Record<string, string>;
        body?: string;
      }) => Promise<{ status: number; statusText: string; headers: Record<string, string> }>;
      apiStreamAbort?: (streamId: string) => void;
      onApiStreamEvent?: (handler: (evt: IpcApiStreamEvent) => void) => () => void;
    };
  }
}
