const fs = require('node:fs');
const path = require('node:path');
const { Client: SshClient } = require('ssh2');

const REMOTE_DIR = '/data/yam/var/luna/data/applemusicair-private';
const CURL = '/opt/bin/curl';

function options(config) {
  const result = {
    host: config.host,
    port: Number(config.port || 2222),
    username: config.user || 'root',
    readyTimeout: 15000,
  };
  if (config.privateKey) {
    result.privateKey = fs.readFileSync(config.privateKey);
    if (config.passphrase) result.passphrase = config.passphrase;
  } else {
    result.password = config.password || '';
  }
  return result;
}

function quote(value) {
  return `'${String(value).replace(/'/g, `'\\''`)}'`;
}

function run(config, command, { allowFailure = false, timeout = 30000 } = {}) {
  return new Promise((resolve, reject) => {
    const conn = new SshClient();
    let done = false;
    const finish = (fn, value) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      try { conn.end(); } catch { /* ignore */ }
      fn(value);
    };
    const timer = setTimeout(() => finish(reject, new Error('SSH-команда не ответила за 30 секунд')), timeout);
    conn.on('ready', () => {
      conn.exec(command, (error, stream) => {
        if (error) return finish(reject, error);
        let stdout = '';
        let stderr = '';
        stream.on('data', (data) => { stdout += data.toString(); });
        stream.stderr.on('data', (data) => { stderr += data.toString(); });
        stream.on('close', (code) => {
          const result = { code, stdout: stdout.trim(), stderr: stderr.trim() };
          if (code !== 0 && !allowFailure) {
            return finish(reject, new Error(result.stderr || result.stdout || `SSH exit ${code}`));
          }
          finish(resolve, result);
        });
      });
    });
    conn.on('error', (error) => finish(reject, error));
    conn.connect(options(config));
  });
}

function runInput(config, command, input, { timeout = 120000 } = {}) {
  return new Promise((resolve, reject) => {
    const conn = new SshClient();
    let done = false;
    const finish = (fn, value) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      try { conn.end(); } catch { /* ignore */ }
      fn(value);
    };
    const timer = setTimeout(() => finish(reject, new Error('SSH-передача не ответила за 120 секунд')), timeout);
    conn.on('ready', () => {
      conn.exec(command, (error, stream) => {
        if (error) return finish(reject, error);
        let stdout = '';
        let stderr = '';
        stream.on('data', (data) => { stdout += data.toString(); });
        stream.stderr.on('data', (data) => { stderr += data.toString(); });
        stream.on('close', (code) => {
          if (code !== 0) {
            return finish(reject, new Error(stderr.trim() || stdout.trim() || `SSH exit ${code}`));
          }
          finish(resolve, { code, stdout: stdout.trim(), stderr: stderr.trim() });
        });
        stream.end(input);
      });
    });
    conn.on('error', (error) => finish(reject, error));
    conn.connect(options(config));
  });
}

async function ensureRemoteDir(config) {
  await run(config, `mkdir -p ${quote(REMOTE_DIR)} && chmod 700 ${quote(REMOTE_DIR)}`);
}

async function uploadFile(config, local, remote) {
  const data = await fs.promises.readFile(local);
  await runInput(
    config,
    `umask 077; cat > ${quote(remote)} && chmod 600 ${quote(remote)}`,
    data,
  );
  return data.length;
}

async function ensureLuna(config, log) {
  const probe = await run(
    config,
    `${CURL} -s -m 3 -o /dev/null -w '%{http_code}' http://127.0.0.1:8099/api/plugins`,
    { allowFailure: true },
  );
  if (probe.stdout.trim() === '200') {
    log('Luna уже запущена.');
    return;
  }
  log('Luna не найдена — устанавливаю runtime по SSH…');
  const script = `set -eu
ROOT=/data/yam
TMP=/tmp/luna-bootstrap
ASSET=luna-yandexmini_2-aarch64-linux-musl
BASE=https://github.com/nyakokitsu/luna/releases/latest/download
C=/opt/bin/curl
rm -rf "$TMP"
mkdir -p "$TMP" "$ROOT/bin" "$ROOT/var/luna/data"
$C -fL --proto '=https' --tlsv1.2 "$BASE/SHA256SUMS" -o "$TMP/SHA256SUMS"
$C -fL --proto '=https' --tlsv1.2 "$BASE/$ASSET" -o "$TMP/$ASSET"
expected=$(awk -v n="$ASSET" '$2 == n {print $1}' "$TMP/SHA256SUMS")
actual=$(sha256sum "$TMP/$ASSET" | awk '{print $1}')
[ -n "$expected" ] && [ "$actual" = "$expected" ] || { echo "Luna checksum mismatch" >&2; exit 1; }
install -m 0755 "$TMP/$ASSET" "$ROOT/bin/luna"
mount -o remount,rw /
trap 'mount -o remount,ro /' EXIT
cat > /etc/init.d/S99luna <<'INIT'
#!/bin/sh
# Managed by AppleMusicAir Companion
set -eu
root=/data/yam
binary=$root/bin/luna
data=$root/var/luna/data
pidfile=$root/var/luna/luna.pid
logfile=$root/var/luna/luna.log
case "\${1:-start}" in
start)
  [ -x "$binary" ] || exit 0
  mkdir -p "$data"
  if [ -f "$pidfile" ] && kill -0 "$(cat "$pidfile")" 2>/dev/null; then exit 0; fi
  rm -f "$pidfile"
  nohup "$binary" --listen 0.0.0.0:8099 --data-dir "$data" >"$logfile" 2>&1 </dev/null &
  echo $! >"$pidfile"
  sleep 1
  ;;
stop)
  [ -f "$pidfile" ] && kill "$(cat "$pidfile")" 2>/dev/null || true
  rm -f "$pidfile"
  ;;
restart) "$0" stop; "$0" start ;;
*) exit 2 ;;
esac
INIT
chmod 0755 /etc/init.d/S99luna
mount -o remount,ro /
trap - EXIT
/etc/init.d/S99luna start
sleep 2
rm -rf "$TMP"
$C -s -m 5 -o /dev/null -w 'api=%{http_code}\n' http://127.0.0.1:8099/api/plugins
`;
  const result = await runInput(config, '/bin/sh -s', script, { timeout: 180000 });
  if (!result.stdout.includes('api=200')) {
    throw new Error('Luna установлена, но API 8099 не отвечает: ' + (result.stdout || result.stderr));
  }
  log('Luna установлена и запущена на 8099.');
}

async function ensureFfmpeg(config, log) {
  const check = await run(
    config,
    'test -x /opt/bin/ffmpeg && /opt/bin/ffmpeg -version >/dev/null 2>&1 && echo yes || echo no',
    { allowFailure: true },
  );
  if (check.stdout.trim() === 'yes') {
    log('FFmpeg уже установлен.');
    return;
  }
  const opkg = await run(config, 'test -x /opt/bin/opkg && echo yes || echo no', { allowFailure: true });
  if (opkg.stdout.trim() !== 'yes') {
    log('FFmpeg отсутствует, opkg не найден — установка пропущена.');
    return;
  }
  log('Устанавливаю FFmpeg и его библиотеки через opkg…');
  const result = await run(
    config,
    '/opt/bin/opkg update >/tmp/opkg-update.log 2>&1; /opt/bin/opkg install --force-reinstall ffmpeg libffmpeg libopus shine libx264 zlib libbz2 libmbedtls >/tmp/opkg-install.log 2>&1; test -x /opt/bin/ffmpeg && /opt/bin/ffmpeg -version >/dev/null 2>&1 && echo installed || (tail -20 /tmp/opkg-install.log; exit 1)',
    { allowFailure: true, timeout: 240000 },
  );
  if (!result.stdout.includes('installed')) {
    throw new Error('Не удалось установить FFmpeg: ' + (result.stderr || result.stdout));
  }
  log('FFmpeg и библиотеки установлены.');
}

async function ensureLunaSettings(config, log) {
  const raw = await run(
    config,
    `${CURL} -s -H 'X-Luna-Local: 1' http://127.0.0.1:8099/api/settings`,
  );
  let settings;
  try {
    settings = JSON.parse(raw.stdout);
  } catch {
    throw new Error('Luna API вернула некорректные настройки');
  }
  const luaEnabled = settings?.lua?.enabled === true;
  if (settings.allow_plugin_binaries === true && luaEnabled) {
    log('Luna: бинарники плагинов и user Lua уже разрешены.');
    return;
  }
  settings.allow_plugin_binaries = true;
  settings.lua = settings.lua || {};
  settings.lua.enabled = true;
  await runInput(
    config,
    `${CURL} -s -X PUT -H 'X-Luna-Local: 1' -H 'Content-Type: application/json' --data-binary @- http://127.0.0.1:8099/api/settings`,
    JSON.stringify(settings),
  );
  log('Luna: включены «Разрешить бинарники плагинов» и «Разрешить user Lua».');
}

async function uploadProfile(config, files, log, { restart = true } = {}) {
  await ensureRemoteDir(config);
  for (const file of files) {
    if (!file || !fs.existsSync(file)) continue;
    const remote = `${REMOTE_DIR}/${path.basename(file)}`;
    await uploadFile(config, file, remote);
    log(`Загружен ${path.basename(file)}`);
  }
  if (restart) await restartService(config, log);
}

async function uploadYap(config, yap, log) {
  if (!yap || !fs.existsSync(yap)) {
    throw new Error('Файл .yap не найден рядом с программой');
  }
  // /tmp is a small tmpfs on the station; stale installers there eventually
  // fill it and make every download fail with "No space left on device".
  await run(config, 'rm -f /tmp/applemusicair-*.yap', { allowFailure: true });
  await uploadFile(config, yap, '/tmp/applemusicair-install.yap');
  log(`Пакет загружен: ${path.basename(yap)}`);
  try {
    const install = `${CURL} -s -H 'X-Luna-Local: 1' -F 'package=@/tmp/applemusicair-install.yap' http://127.0.0.1:8099/api/plugins`;
    const result = await run(config, install, { timeout: 120000 });
    if (!result.stdout.includes('applemusicair') && !result.stdout.includes('version')) {
      log(`Luna ответила: ${result.stdout || result.stderr}`);
    }
    await run(config, `${CURL} -s -X POST -H 'X-Luna-Local: 1' -H 'Content-Type: application/json' -d '{}' http://127.0.0.1:8099/api/plugins/applemusicair/stop`, { allowFailure: true });
    await run(config, `${CURL} -s -X POST -H 'X-Luna-Local: 1' -H 'Content-Type: application/json' -d '{}' http://127.0.0.1:8099/api/plugins/applemusicair/service/enable`);
    log('Плагин установлен и запущен через Luna.');
  } finally {
    await run(config, 'rm -f /tmp/applemusicair-install.yap', { allowFailure: true });
  }
}

async function restartService(config, log) {
  const stop = `${CURL} -s -X POST -H 'X-Luna-Local: 1' -H 'Content-Type: application/json' -d '{}' http://127.0.0.1:8099/api/plugins/applemusicair/stop`;
  const enable = `${CURL} -s -X POST -H 'X-Luna-Local: 1' -H 'Content-Type: application/json' -d '{}' http://127.0.0.1:8099/api/plugins/applemusicair/service/enable`;
  await run(config, stop, { allowFailure: true });
  await new Promise((resolve) => setTimeout(resolve, 700));
  await run(config, enable);
  log('Сервис applemusicair перезапущен.');
}

async function readDeveloperToken(config) {
  const paths = [
    `${REMOTE_DIR}/config.json`,
    '/data/yam/var/luna/data/apple-music-private/config.json',
  ];
  for (const remote of paths) {
    const result = await run(config, `cat ${quote(remote)}`, { allowFailure: true });
    if (result.code !== 0 || !result.stdout) continue;
    try {
      const value = JSON.parse(result.stdout);
      const token = String(value.apple_app_token || '').trim();
      if (token && !token.startsWith('YOUR_')) return token;
    } catch {
      // Try the next profile.
    }
  }
  return '';
}

module.exports = {
  uploadProfile,
  uploadYap,
  restartService,
  readDeveloperToken,
  ensureLuna,
  ensureLunaSettings,
  ensureFfmpeg,
  uploadFile,
  run,
};
