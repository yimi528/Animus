export interface DiskUiPluginPack {
  id: string;
  name: string;
  description?: string;
  author?: string;
  version?: string;
  styleCss?: string;
  widgetCode?: string;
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
      getPathForFile: (file: File) => string;
    };
  }
}
