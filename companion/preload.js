const { contextBridge, ipcRenderer } = require('electron');

contextBridge.exposeInMainWorld('companion', {
  detect: (folder) => ipcRenderer.invoke('detect', folder),
  pickFolder: () => ipcRenderer.invoke('pick-folder'),
  pickKey: () => ipcRenderer.invoke('pick-key'),
  upload: (options) => ipcRenderer.invoke('upload', options),
  install: (options) => ipcRenderer.invoke('install', options),
  login: (options) => ipcRenderer.invoke('login', options),
  openReadme: () => ipcRenderer.invoke('open-readme'),
  onLog: (callback) => {
    const listener = (_event, message) => callback(message);
    ipcRenderer.on('log', listener);
    return () => ipcRenderer.removeListener('log', listener);
  },
});
