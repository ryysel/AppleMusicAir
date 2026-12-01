const { BrowserWindow, session } = require('electron');

function header(headers, name) {
  const wanted = name.toLowerCase();
  for (const [key, value] of Object.entries(headers || {})) {
    if (key.toLowerCase() === wanted) return String(value);
  }
  return '';
}

function cookieToken(cookie) {
  const match = String(cookie || '').match(/(?:^|;\s*)media-user-token=([^;]+)/i);
  if (!match) return '';
  try {
    return decodeURIComponent(match[1]);
  } catch {
    return match[1];
  }
}

/**
 * Open the real Apple Music web player and capture the two tokens that the
 * player itself sends to amp-api.music.apple.com:
 *   Authorization: Bearer <developer JWT>  -> apple_app_token
 *   Media-User-Token / cookie              -> apple_user_token
 * No developer token or MusicKit page is needed.
 */
function capture({ parent, log, timeoutMs = 10 * 60 * 1000 }) {
  return new Promise((resolve, reject) => {
    const partition = 'persist:applemusicair-login';
    const ses = session.fromPartition(partition);
    let appToken = '';
    let userToken = '';
    let finished = false;
    const filter = { urls: ['*://amp-api.music.apple.com/*', '*://*.music.apple.com/*'] };

    const cleanup = (win) => {
      try { ses.webRequest.onBeforeSendHeaders(filter, null); } catch { /* ignore */ }
      clearTimeout(timer);
      if (win && !win.isDestroyed()) win.close();
    };

    const finish = (win, error) => {
      if (finished) return;
      finished = true;
      cleanup(win);
      if (error) reject(error);
      else resolve({ appToken, userToken });
    };

    const onHeaders = (details, callback) => {
      const headers = details.requestHeaders || {};
      const auth = header(headers, 'authorization');
      if (auth.toLowerCase().startsWith('bearer ')) {
        const value = auth.slice(7).trim();
        if (value.startsWith('eyJ')) appToken = value;
      }
      const direct = header(headers, 'media-user-token');
      if (direct) userToken = direct;
      const fromCookie = cookieToken(header(headers, 'cookie'));
      if (fromCookie) userToken = fromCookie;
      callback({ requestHeaders: details.requestHeaders });
      if (appToken && userToken) {
        finish(win, null);
        return;
      }
      // Apple may keep the media-user-token cookie HttpOnly; the Cookie header
      // is not always visible to webRequest, so read it from the session too.
      ses.cookies.get({ name: 'media-user-token' }).then((cookies) => {
        const cookie = cookies.find((item) => item.name === 'media-user-token');
        if (cookie && cookie.value) {
          userToken = cookie.value;
          if (appToken) finish(win, null);
        }
      }).catch(() => {});
    };

    const timer = setTimeout(() => finish(win, new Error('Не удалось получить токены Apple Music за 10 минут')), timeoutMs);
    ses.webRequest.onBeforeSendHeaders(filter, onHeaders);

    const win = new BrowserWindow({
      parent,
      width: 1120,
      height: 820,
      minWidth: 780,
      minHeight: 560,
      title: 'Apple Music — вход',
      backgroundColor: '#070b14',
      autoHideMenuBar: true,
      webPreferences: {
        partition,
        contextIsolation: true,
        nodeIntegration: false,
      },
    });
    win.on('closed', () => finish(win, new Error('Окно Apple Music закрыто до входа')));
    win.webContents.setUserAgent(
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 ' +
      '(KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36',
    );
    win.loadURL('https://music.apple.com/');
    log('Открыто окно Apple Music. Войдите в Apple ID — токены заберутся автоматически.');
  });
}

module.exports = { capture };
