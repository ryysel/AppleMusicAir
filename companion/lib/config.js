const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');

function defaults(developerToken = '') {
  return {
    apple_app_token: developerToken,
    apple_user_token: '',
    agent_token: crypto.randomBytes(32).toString('hex'),
    ffmpeg: '/opt/bin/ffmpeg',
    port: 8098,
    recognition_port: 9875,
    max_download_bytes: 33554432,
    quasar: { native_music: 'block' },
    dependencies: { check_on_start: true, auto_install: true },
    aplay: '/usr/bin/aplay',
    pcm: 'default',
    native_volume_file: '/data/quasar/data/last_vendor_volume',
    native_volume_max: 100,
    equalizer_enabled: true,
    equalizer_config: '/data/quasar/data/user_config.dat',
    equalizer_preamp_db: null,
    queue_gain_db: 0,
    audio_passthrough: false,
    content_gain_db: 0,
  };
}

function ensure(file, developerToken = '') {
  let value = null;
  if (fs.existsSync(file)) {
    try {
      value = JSON.parse(fs.readFileSync(file, 'utf8'));
    } catch {
      value = null;
    }
  }
  if (!value || typeof value !== 'object') {
    value = defaults(developerToken);
  }
  if (!value.agent_token) {
    value.agent_token = crypto.randomBytes(32).toString('hex');
  }
  if (developerToken && !String(developerToken).startsWith('YOUR_')) {
    value.apple_app_token = developerToken;
  }
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, JSON.stringify(value, null, 2), 'utf8');
  try {
    fs.chmodSync(file, 0o600);
  } catch {
    // Windows ignores POSIX modes.
  }
  return file;
}

function update(file, developerToken, userToken) {
  ensure(file, developerToken);
  const value = JSON.parse(fs.readFileSync(file, 'utf8'));
  value.apple_app_token = developerToken;
  value.apple_user_token = userToken;
  fs.writeFileSync(file, JSON.stringify(value, null, 2), 'utf8');
  return file;
}

module.exports = { ensure, update };
