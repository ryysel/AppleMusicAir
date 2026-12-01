const fs = require('node:fs');
const path = require('node:path');

function candidateDirs(folder) {
  const dirs = [];
  if (folder) dirs.push(folder);
  if (process.env.PORTABLE_EXECUTABLE_DIR) dirs.push(process.env.PORTABLE_EXECUTABLE_DIR);
  dirs.push(path.dirname(process.execPath));
  dirs.push(process.cwd());
  dirs.push(path.join(__dirname, '..'));
  dirs.push(path.join(process.resourcesPath || '', '..'));
  return [...new Set(dirs.filter(Boolean))];
}

function findIn(dirs, name) {
  for (const dir of dirs) {
    const direct = path.join(dir, name);
    if (fs.existsSync(direct)) return direct;
    const profile = path.join(dir, 'profile', name);
    if (fs.existsSync(profile)) return profile;
  }
  return null;
}

function findYap(dirs) {
  const candidates = [];
  for (const dir of dirs) {
    if (!fs.existsSync(dir)) continue;
    for (const name of fs.readdirSync(dir)) {
      if (/^applemusicair-luna-.*armv7\.yap$/i.test(name)) {
        candidates.push(path.join(dir, name));
      }
    }
  }
  candidates.sort((a, b) => fs.statSync(b).mtimeMs - fs.statSync(a).mtimeMs);
  return candidates[0] || null;
}

function readToken(configPath) {
  if (!configPath) return '';
  try {
    const value = JSON.parse(fs.readFileSync(configPath, 'utf8'));
    const token = String(value.apple_app_token || '');
    return token.startsWith('YOUR_') ? '' : token;
  } catch {
    return '';
  }
}

function detect(folder, configPath) {
  const dirs = candidateDirs(folder);
  const localConfig = findIn(dirs, 'config.json');
  const config = localConfig || configPath || null;
  return {
    folder: dirs[0] || '',
    config,
    configGenerated: !localConfig && Boolean(configPath),
    example: findIn(dirs, 'config.example.json'),
    clientId: findIn(dirs, 'client_id.bin'),
    privateKey: findIn(dirs, 'private_key.pem'),
    yap: findYap(dirs),
    developerToken: readToken(config) || readToken(findIn(dirs, 'config.example.json')),
  };
}

function updateConfig(configPath, developerToken, userToken) {
  const value = JSON.parse(fs.readFileSync(configPath, 'utf8'));
  value.apple_app_token = developerToken;
  value.apple_user_token = userToken;
  fs.writeFileSync(configPath, JSON.stringify(value, null, 2), 'utf8');
}

module.exports = { detect, updateConfig };
