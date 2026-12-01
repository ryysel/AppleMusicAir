const { app, BrowserWindow, dialog, ipcMain, shell } = require('electron');
const path = require('node:path');
const fs = require('node:fs');
const os = require('node:os');
const { detect } = require('./lib/detect');
const { ensure, update } = require('./lib/config');
const station = require('./lib/station');
const { capture } = require('./lib/browser');

let win;

function log(message) {
  if (win && !win.isDestroyed()) win.webContents.send('log', String(message));
}

function createWindow() {
  win = new BrowserWindow({
    width: 1040,
    height: 880,
    minWidth: 860,
    minHeight: 700,
    title: 'AppleMusicAir Companion',
    backgroundColor: '#070b14',
    autoHideMenuBar: true,
    webPreferences: {
      preload: path.join(__dirname, 'preload.js'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: false,
    },
  });
  win.loadFile(path.join(__dirname, 'renderer', 'index.html'));
}

function localConfig() {
  return path.join(app.getPath('userData'), 'config.json');
}

function defaultKey() {
  const candidates = [
    path.join(os.homedir(), '.ssh', 'id_ed25519'),
    path.join(os.homedir(), '.ssh', 'id_rsa'),
    path.join(os.homedir(), '.ssh', 'id_ecdsa'),
  ];
  return candidates.find((candidate) => fs.existsSync(candidate)) || null;
}

function configured(folder, developerToken = '') {
  return detect(folder, ensure(localConfig(), developerToken));
}

function connection(options) {
  if (!options || !String(options.host || '').trim()) {
    throw new Error('Укажите IP колонки');
  }
  const port = Number(options.port);
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    throw new Error('Некорректный SSH-порт');
  }
  const password = String(options.password || '');
  const privateKey = String(options.privateKey || '').trim() || (password ? null : defaultKey());
  if (privateKey && !fs.existsSync(privateKey)) {
    throw new Error('SSH-ключ не найден: ' + privateKey);
  }
  return {
    host: String(options.host).trim(),
    port,
    user: String(options.user || 'root').trim(),
    password,
    privateKey,
    passphrase: String(options.passphrase || ''),
    folder: String(options.folder || ''),
  };
}

function profileFiles(folder) {
  const found = configured(folder);
  if (!found.clientId || !found.privateKey) {
    throw new Error('Нужны client_id.bin и private_key.pem рядом с программой');
  }
  return { found, files: [found.clientId, found.privateKey] };
}

function hasSession(configPath) {
  try {
    const value = JSON.parse(fs.readFileSync(configPath, 'utf8'));
    return Boolean(value.apple_app_token && !String(value.apple_app_token).startsWith('YOUR_') && value.apple_user_token);
  } catch {
    return false;
  }
}

ipcMain.handle('detect', (_event, folder) => {
  const found = configured(folder);
  return { ...found, defaultKey: defaultKey() };
});

ipcMain.handle('pick-folder', async () => {
  const result = await dialog.showOpenDialog(win, { properties: ['openDirectory'] });
  return result.canceled ? null : result.filePaths[0];
});

ipcMain.handle('pick-key', async () => {
  const result = await dialog.showOpenDialog(win, {
    properties: ['openFile'],
    filters: [{ name: 'SSH key', extensions: ['*'] }],
  });
  return result.canceled ? null : result.filePaths[0];
});

ipcMain.handle('upload', async (_event, raw) => {
  const config = connection(raw);
  const { found, files } = profileFiles(config.folder);
  if (hasSession(found.config)) {
    files.push(found.config);
  } else {
    log('config.json создан, но ещё без сессии: сначала войдите в Apple Music.');
  }
  await station.uploadProfile(config, files, log);
  return { ok: true };
});

ipcMain.handle('install', async (_event, raw) => {
  const config = connection(raw);
  const { found, files } = profileFiles(config.folder);
  await station.ensureLuna(config, log);
  await station.ensureLunaSettings(config, log);
  await station.ensureFfmpeg(config, log);
  if (raw.installYap) {
    if (!found.yap) throw new Error('Рядом с программой нет applemusicair-luna-*.yap');
    await station.uploadYap(config, found.yap, log);
  }
  await station.uploadProfile(config, files, log);
  if (!hasSession(found.config)) {
    log('config.json создан; он уйдёт на колонку после входа в Apple Music.');
  }
  return { ok: true };
});

ipcMain.handle('login', async (_event, raw) => {
  const config = connection(raw);
  const found = configured(config.folder);
  await station.ensureLunaSettings(config, log);
  if (!raw.sessionOnly) {
    const { files } = profileFiles(config.folder);
    await station.uploadProfile(config, files, log, { restart: false });
  }
  log('Открываю настоящий веб-плеер Apple Music; developer и user token будут взяты из его запросов.');
  const tokens = await capture({ parent: win, log });
  update(found.config, tokens.appToken, tokens.userToken);
  await station.uploadProfile(config, [found.config], log);
  log('Токены Apple Music сохранены в config.json и отправлены на колонку.');
  return { ok: true };
});

ipcMain.handle('open-readme', () => {
  const candidates = [
    path.join(process.env.PORTABLE_EXECUTABLE_DIR || '', 'README.md'),
    path.join(path.dirname(process.execPath), 'README.md'),
    path.join(process.resourcesPath || '', 'README.md'),
    path.join(__dirname, 'README.md'),
  ];
  const file = candidates.find((candidate) => candidate && fs.existsSync(candidate));
  if (file) shell.openPath(file);
});

app.whenReady().then(() => {
  createWindow();
  app.on('activate', () => {
    if (BrowserWindow.getAllWindows().length === 0) createWindow();
  });
});

app.on('window-all-closed', () => {
  if (process.platform !== 'darwin') app.quit();
});
