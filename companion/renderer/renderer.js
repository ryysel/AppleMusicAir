const api = window.companion;
const $ = (id) => document.getElementById(id);
const controls = ['host', 'port', 'user', 'folder', 'privateKey'];
let folder = '';

function log(message, error = false) {
  const line = document.createElement('span');
  line.className = error ? 'error' : '';
  line.textContent = `[${new Date().toLocaleTimeString('ru-RU')}] ${message}\n`;
  $('log').appendChild(line);
  $('log').scrollTop = $('log').scrollHeight;
}

function status(text, kind = '') {
  const pill = $('connectionState');
  pill.textContent = text;
  pill.className = `pill ${kind}`.trim();
}

function setBusy(busy, step = '') {
  document.querySelectorAll('button').forEach((button) => {
    if (button.id !== 'browse' && button.id !== 'keyBrowse' && button.id !== 'readme') button.disabled = busy;
  });
  if (busy) $('step').textContent = step || 'Работаю…';
}

function apply(found) {
  folder = found.folder || folder;
  const map = {
    config: found.config,
    client: found.clientId,
    key: found.privateKey,
    yap: found.yap,
  };
  for (const [key, path] of Object.entries(map)) {
    const row = document.querySelector(`.file[data-file="${key}"]`);
    row.classList.toggle('found', Boolean(path));
    row.querySelector('.path').textContent = path || 'не найден';
    row.querySelector('.path').title = path || '';
  }
  if (!$('folder').value) $('folder').value = folder;
  if (found.defaultKey && !$('privateKey').value) $('privateKey').value = found.defaultKey;
  $('installYap').disabled = !found.yap;
  $('installYap').checked = Boolean(found.yap);
  if (found.config && found.clientId && found.privateKey) {
    status('Файлы готовы', 'ok');
    $('stationDot').classList.add('ok');
  } else {
    status('Не хватает файлов', 'bad');
    $('stationDot').classList.remove('ok');
  }
}

async function detect() {
  const found = await api.detect($('folder').value.trim() || '');
  apply(found);
  localStorage.setItem('folder', $('folder').value);
}

function collect() {
  const value = (id) => $(id).value.trim();
  return {
    host: value('host'),
    port: value('port'),
    user: value('user'),
    password: $('password').value,
    folder: value('folder'),
    privateKey: value('privateKey'),
    installYap: $('installYap').checked,
    sessionOnly: false,
  };
}

async function run(label, action) {
  setBusy(true, label);
  log(label);
  try {
    await action();
    log(`${label}: готово.`);
    status('Готово', 'ok');
  } catch (error) {
    log(`${label}: ${error.message || error}`, true);
    status('Ошибка', 'bad');
  } finally {
    setBusy(false, 'Готово');
    $('step').textContent = 'Готово';
  }
}

function remember() {
  for (const id of ['host', 'port', 'user', 'folder', 'privateKey']) {
    localStorage.setItem(id, $(id).value);
  }
}

for (const id of controls) {
  $(id).addEventListener('input', remember);
}
$('folder').addEventListener('change', () => detect().catch((error) => log(error.message, true)));
$('refresh').addEventListener('click', () => detect().catch((error) => log(error.message, true)));
$('browse').addEventListener('click', async () => {
  const selected = await api.pickFolder();
  if (selected) {
    $('folder').value = selected;
    remember();
    await detect();
  }
});
$('keyBrowse').addEventListener('click', async () => {
  const selected = await api.pickKey();
  if (selected) {
    $('privateKey').value = selected;
    remember();
  }
});
$('readme').addEventListener('click', () => api.openReadme());

$('install').addEventListener('click', () => run('Установка плагина', () => api.install(collect())));
$('upload').addEventListener('click', () => run('Загрузка профиля', () => api.upload(collect())));
$('login').addEventListener('click', () => run('Вход в Apple Music', () => api.login(collect())));
$('session').addEventListener('click', () => run('Обновление сессии', () => api.login({ ...collect(), sessionOnly: true })));

api.onLog((message) => log(message));
for (const [id, value] of Object.entries({ host: '', port: '2222', user: 'root' })) {
  if (!$(id).value && value) $(id).value = value;
  const saved = localStorage.getItem(id);
  if (saved) $(id).value = saved;
}
const savedFolder = localStorage.getItem('folder');
if (savedFolder) $('folder').value = savedFolder;
const savedKey = localStorage.getItem('privateKey');
if (savedKey) $('privateKey').value = savedKey;
detect().catch((error) => log(error.message, true));
