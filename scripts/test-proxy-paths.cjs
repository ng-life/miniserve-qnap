#!/usr/bin/env node
// Execute the shipped page script as if QTS displayed it at different URLs.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const html = fs.readFileSync(path.join(__dirname, '../shared/index.html'), 'utf8');
const scriptMatches = [...html.matchAll(/<script>([\s\S]*?)<\/script>/g)];
assert.equal(scriptMatches.length, 1, 'Expected exactly one inline <script> block in shared/index.html');
const script = scriptMatches[0][1];

const textFields = [
  'share_dir', 'listen_address', 'extra_interfaces', 'port', 'workers', 'title',
  'route_prefix', 'file_external_url', 'allowed_upload_dir', 'on_duplicate_files',
  'web_upload_concurrency', 'upload_chmod', 'upload_temp_dir', 'raw_media_type',
  'allowed_rm_dir', 'color_scheme', 'color_scheme_dark', 'sorting_method',
  'sorting_order', 'size_display', 'index_file', 'username', 'password',
  'auth_hashes', 'tls_cert', 'tls_key', 'log_color', 'custom_headers',
];
const checkboxes = [
  'random_route', 'follow_symlinks', 'show_symlink_info', 'upload', 'mkdir', 'pastebin',
  'media_type_image', 'media_type_audio', 'media_type_video', 'rm_files',
  'dirs_first', 'directory_size', 'hidden', 'spa', 'pretty_urls', 'disable_indexing',
  'qrcode', 'readme', 'show_wget_footer', 'hide_version_footer', 'hide_theme_selector',
  'enable_zip', 'enable_tar_gz', 'enable_tar', 'enable_webdav', 'compress_response',
  'verbose', 'quiet',
];

function makeElement(id) {
  const attrs = new Map();
  return {
    id,
    value: '',
    placeholder: '',
    textContent: '',
    innerHTML: '',
    href: '',
    checked: false,
    disabled: false,
    hidden: false,
    type: checkboxes.includes(id) ? 'checkbox' : (id === 'password' ? 'password' : 'text'),
    classList: { toggle() {}, add() {}, remove() {} },
    listeners: {},
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.get(k); },
    removeAttribute(k) { attrs.delete(k); },
    addEventListener(event, handler) { this.listeners[event] = handler; },
    querySelectorAll() { return []; },
    showModal() { this.open = true; },
    close() { this.open = false; },
    scrollIntoView() {},
  };
}

async function checkPage(pagePath) {
  const elements = new Map([...html.matchAll(/id="([^"]+)"/g)].map(match => [match[1], makeElement(match[1])]));
  const config = {
    share_dir: '/share/Public',
    listen_address: '127.0.0.1',
    extra_interfaces: '',
    port: 25006,
    workers: 4,
    title: 'Original title',
    route_prefix: '',
    random_route: false,
    file_external_url: '',
    follow_symlinks: true,
    show_symlink_info: false,
    upload: false,
    allowed_upload_dir: '',
    mkdir: false,
    pastebin: false,
    on_duplicate_files: 'error',
    web_upload_concurrency: 0,
    upload_chmod: '',
    upload_temp_dir: '',
    media_type_image: false,
    media_type_audio: false,
    media_type_video: false,
    raw_media_type: '',
    rm_files: false,
    allowed_rm_dir: '',
    color_scheme: 'squirrel',
    color_scheme_dark: 'ayu-dark',
    sorting_method: 'name',
    sorting_order: 'asc',
    size_display: 'human',
    dirs_first: true,
    directory_size: false,
    hidden: false,
    index_file: '',
    spa: false,
    pretty_urls: false,
    disable_indexing: false,
    qrcode: false,
    readme: false,
    show_wget_footer: false,
    hide_version_footer: false,
    hide_theme_selector: false,
    username: '',
    password: '',
    auth_hashes: '',
    tls_cert: '',
    tls_key: '',
    enable_zip: true,
    enable_tar_gz: true,
    enable_tar: false,
    enable_webdav: false,
    compress_response: false,
    verbose: true,
    quiet: false,
    log_color: 'never',
    custom_headers: '',
  };
  let running = true;
  const requests = [];
  const payload = () => ({
    running,
    pid: running ? 1234 : null,
    started_at: running ? 1 : 0,
    miniserve_version: '0.35.0',
    manager_version: '1.3.0',
    password_set: false,
    tls_enabled: false,
    effective_route: '',
    service_url: 'http://127.0.0.1:25006',
    last_error: null,
    network_interfaces: ['192.168.1.50'],
    config: {...config},
    logs: [],
  });
  const context = vm.createContext({
    location: {pathname: pagePath, hostname: 'nas.example'},
    URL,
    URLSearchParams,
    document: {
      createElement() { return makeElement('tmp'); },
      getElementById(id) {
        assert.ok(elements.has(id), `Missing page element: ${id}`);
        return elements.get(id);
      },
      querySelectorAll() { return []; },
    },
    async fetch(url, options = {}) {
      const parsed = new URL(url, `https://nas.example${pagePath}`);
      const pathname = parsed.pathname;
      const method = String(options.method || 'GET').toUpperCase();
      requests.push({pathname, search: parsed.search, method, options});
      assert.equal(options.credentials, 'same-origin');
      if (method !== 'GET' && method !== 'HEAD' && method !== 'OPTIONS') {
        assert.equal(options.headers && options.headers['X-Miniserve-QNAP'], '1', `Missing CSRF header on ${method} ${pathname}`);
      }
      if (pathname === '/miniserve/api/status') {
        return {ok: true, status: 200, async json() { return payload(); }};
      }
      if (pathname === '/miniserve/api/dirs') {
        return {
          ok: true,
          status: 200,
          async json() {
            return {current_path: '/share', parent_path: '/', entries: [{name: 'Public', path: '/share/Public', kind: 'dir'}]};
          },
        };
      }
      if (pathname === '/miniserve/api/config') {
        assert.equal(method, 'PUT');
        Object.assign(config, JSON.parse(options.body));
        return {ok: true, status: 200, async json() { return payload(); }};
      }
      if (pathname === '/miniserve/api/stop') {
        assert.equal(method, 'POST');
        running = false;
        return {ok: true, status: 200, async json() { return payload(); }};
      }
      if (pathname === '/miniserve/api/start') {
        assert.equal(method, 'POST');
        running = true;
        return {ok: true, status: 200, async json() { return payload(); }};
      }
      if (pathname === '/miniserve/api/restart') {
        assert.equal(method, 'POST');
        running = true;
        return {ok: true, status: 200, async json() { return payload(); }};
      }
      if (pathname === '/miniserve/api/logs/clear') {
        assert.equal(method, 'POST');
        return {ok: true, status: 200, async json() { return {ok: true, message: '日志已清空'}; }};
      }
      return {ok: false, status: 404, async json() { return {message: `Proxy route not found: ${pathname}`}; }};
    },
    Intl, Date, setTimeout() { return 0; }, clearTimeout() {}, setInterval() {},
  });

  vm.runInContext(script, context);
  await vm.runInContext('refresh(true)', context);
  assert.equal(elements.get('status-title').textContent, '服务运行中');
  assert.equal(elements.get('title').value, 'Original title');
  assert.equal(elements.get('port').value, 25006);
  assert.equal(elements.get('follow_symlinks').checked, true);
  assert.equal(elements.get('version').textContent, 'miniserve 0.35.0 · QPKG v1.3.0');

  // Verify one-menu-one-page switching across all 8 views.
  const pageIds = ['overview', 'network', 'upload', 'appearance', 'security', 'advanced', 'logs', 'about'];
  const nonConfigPages = new Set(['overview', 'logs', 'about']);
  for (const target of pageIds) {
    vm.runInContext(`switchPage('${target}')`, context);
    for (const candidate of pageIds) {
      assert.equal(elements.get(`page-${candidate}`).hidden, candidate !== target, `Page ${candidate} visibility mismatch when active=${target}`);
    }
    assert.equal(elements.get('config-form').hidden, nonConfigPages.has(target), `config-form visibility mismatch on page ${target}`);
  }
  vm.runInContext("switchPage('overview')", context);

  // Verify theme toggle cycles meta color-scheme cleanly.
  assert.equal(elements.get('color-scheme-meta').getAttribute('content'), 'light dark');
  elements.get('theme-toggle').listeners.click();
  assert.equal(elements.get('color-scheme-meta').getAttribute('content'), 'light');
  elements.get('theme-toggle').listeners.click();
  assert.equal(elements.get('color-scheme-meta').getAttribute('content'), 'dark');
  elements.get('theme-toggle').listeners.click();
  assert.equal(elements.get('color-scheme-meta').getAttribute('content'), 'light dark');

  // Verify dependency syncing for upload, media types, rm_files, random_route, index_file, follow_symlinks, verbose/quiet.
  assert.equal(elements.get('allowed_upload_dir').disabled, true);
  assert.equal(elements.get('mkdir').disabled, true);
  assert.equal(elements.get('pastebin').disabled, true);
  assert.equal(elements.get('on_duplicate_files').disabled, true);
  assert.equal(elements.get('web_upload_concurrency').disabled, true);
  assert.equal(elements.get('upload_chmod').disabled, true);
  assert.equal(elements.get('upload_temp_dir').disabled, true);
  assert.equal(elements.get('media_type_image').disabled, true);
  assert.equal(elements.get('raw_media_type').disabled, true);
  assert.equal(elements.get('allowed_rm_dir').disabled, true);
  assert.equal(elements.get('spa').disabled, true);
  assert.equal(elements.get('show_symlink_info').disabled, false);

  elements.get('upload').checked = true;
  elements.get('upload').listeners.change();
  assert.equal(elements.get('allowed_upload_dir').disabled, false);
  assert.equal(elements.get('mkdir').disabled, false);
  assert.equal(elements.get('pastebin').disabled, false);
  assert.equal(elements.get('on_duplicate_files').disabled, false);
  assert.equal(elements.get('web_upload_concurrency').disabled, false);
  assert.equal(elements.get('upload_chmod').disabled, false);
  assert.equal(elements.get('upload_temp_dir').disabled, false);
  assert.equal(elements.get('media_type_image').disabled, false);
  assert.equal(elements.get('raw_media_type').disabled, false);

  elements.get('media_type_image').checked = true;
  elements.get('raw_media_type').value = 'text/*';
  elements.get('raw_media_type').listeners.input();
  assert.equal(elements.get('media_type_image').checked, false);
  assert.equal(elements.get('media_type_image').disabled, true);

  elements.get('rm_files').checked = true;
  elements.get('rm_files').listeners.change();
  assert.equal(elements.get('allowed_rm_dir').disabled, false);

  elements.get('route_prefix').value = '/files';
  elements.get('random_route').checked = true;
  elements.get('random_route').listeners.change();
  assert.equal(elements.get('route_prefix').value, '');
  assert.equal(elements.get('route_prefix').disabled, true);
  elements.get('random_route').checked = false;
  elements.get('random_route').listeners.change();
  assert.equal(elements.get('route_prefix').disabled, false);

  elements.get('index_file').value = 'index.html';
  elements.get('index_file').listeners.input();
  assert.equal(elements.get('spa').disabled, false);

  elements.get('follow_symlinks').checked = false;
  elements.get('follow_symlinks').listeners.change();
  assert.equal(elements.get('show_symlink_info').disabled, true);
  elements.get('follow_symlinks').checked = true;
  elements.get('follow_symlinks').listeners.change();
  assert.equal(elements.get('show_symlink_info').disabled, false);

  elements.get('quiet').checked = true;
  elements.get('quiet').listeners.change();
  assert.equal(elements.get('verbose').checked, false);
  elements.get('verbose').checked = true;
  elements.get('verbose').listeners.change();
  assert.equal(elements.get('quiet').checked, false);

  // Verify pure-JS SHA-256 hash account generator vector.
  elements.get('hash-user').value = 'alice';
  elements.get('hash-pass').value = 'abc';
  elements.get('add-hash-user').listeners.click();
  assert.equal(
    elements.get('auth_hashes').value,
    'alice:sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad'
  );

  // Verify config save includes CSRF header and persists new fields.
  elements.get('title').value = 'Updated title';
  elements.get('workers').value = '6';
  elements.get('pastebin').checked = true;
  elements.get('custom_headers').value = 'X-Demo: 1';
  await elements.get('config-form').listeners.submit({preventDefault() {}});
  assert.equal(config.title, 'Updated title');
  assert.equal(config.workers, 6);
  assert.equal(config.pastebin, true);
  assert.equal(config.custom_headers, 'X-Demo: 1');
  assert.equal(elements.get('toast').textContent, '配置已保存，Miniserve 已重启');

  // Verify stop/start/restart buttons and dir browser use /miniserve/api/ with CSRF on mutations.
  await elements.get('toggle-service').listeners.click();
  assert.equal(running, false);
  assert.equal(elements.get('status-title').textContent, '服务已停止');
  await elements.get('toggle-service').listeners.click();
  assert.equal(running, true);
  await elements.get('restart-service').listeners.click();
  assert.equal(running, true);

  elements.get('browse-dir').listeners.click();
  await vm.runInContext('loadDirBrowser("/share")', context);
  assert.equal(elements.get('dir-current').textContent, '/share');

  await vm.runInContext('refresh(false)', context);
  assert.ok(requests.some(request => request.pathname === '/miniserve/api/status'));
  assert.ok(requests.some(request => request.pathname === '/miniserve/api/config'));
  assert.ok(requests.some(request => request.pathname === '/miniserve/api/dirs'));
  assert.ok(requests.some(request => request.pathname === '/miniserve/api/stop'));
  assert.ok(requests.some(request => request.pathname === '/miniserve/api/start'));
  assert.ok(requests.some(request => request.pathname === '/miniserve/api/restart'));
  assert.ok(requests.every(request => request.pathname.startsWith('/miniserve/api/')));
  for (const field of textFields) assert.ok(elements.has(field), `Missing text field ${field}`);
  for (const field of checkboxes) assert.ok(elements.has(field), `Missing checkbox field ${field}`);
  console.log(`PASS ${pagePath}: 8-page switching, proxy paths, CSRF, SHA-256 generator, dirs, and dependencies OK`);
}

(async () => {
  for (const pagePath of ['/miniserve', '/miniserve/', '/', '/index.html', '/cgi-bin/', '/cgi-bin/qpkg.cgi?name=miniserve-qnap']) {
    await checkPage(pagePath);
  }
})().catch(error => {
  console.error(error);
  process.exitCode = 1;
});
