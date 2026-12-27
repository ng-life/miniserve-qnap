#!/usr/bin/env node
// Execute the shipped page script as if QTS displayed it at different URLs.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const html = fs.readFileSync(path.join(__dirname, '../shared/index.html'), 'utf8');
const script = html.match(/<script>([\s\S]*?)<\/script>/)[1];
const textFields = [
  'share_dir', 'listen_address', 'port', 'title', 'route_prefix',
  'on_duplicate_files', 'username', 'password',
  'color_scheme', 'color_scheme_dark', 'sorting_method', 'sorting_order',
  'size_display', 'index_file', 'workers',
];
const checkboxes = [
  'upload', 'mkdir', 'rm_files', 'pastebin', 'hidden', 'follow_symlinks', 'show_symlink_info',
  'dirs_first', 'directory_size', 'pretty_urls', 'spa', 'disable_indexing', 'qrcode', 'readme',
  'enable_zip', 'enable_tar_gz', 'enable_tar', 'enable_webdav', 'compress_response',
  'show_wget_footer', 'hide_version_footer', 'hide_theme_selector',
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
    port: 18080,
    title: 'Original title',
    route_prefix: '',
    upload: false,
    mkdir: false,
    rm_files: false,
    on_duplicate_files: 'error',
    pastebin: false,
    hidden: false,
    follow_symlinks: false,
    show_symlink_info: false,
    username: '',
    password: '',
    color_scheme: 'squirrel',
    color_scheme_dark: 'ayu-dark',
    sorting_method: 'name',
    sorting_order: 'asc',
    dirs_first: true,
    directory_size: false,
    size_display: 'human',
    index_file: '',
    spa: false,
    pretty_urls: false,
    disable_indexing: false,
    qrcode: false,
    readme: false,
    enable_zip: true,
    enable_tar_gz: true,
    enable_tar: false,
    enable_webdav: false,
    compress_response: false,
    show_wget_footer: false,
    hide_version_footer: false,
    hide_theme_selector: false,
    workers: 4,
  };
  let running = true;
  const requests = [];
  const payload = () => ({
    running,
    pid: running ? 1234 : null,
    started_at: running ? 1 : 0,
    miniserve_version: '0.35.0',
    manager_version: '1.2.0',
    password_set: false,
    service_url: 'http://127.0.0.1:18080',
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
            return {current_path: '/share', parent_path: '/', entries: [{name: 'Public', path: '/share/Public'}]};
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
  assert.equal(elements.get('version').textContent, 'miniserve 0.35.0 · QPKG v1.2.0');

  // Verify theme toggle cycles meta color-scheme cleanly.
  assert.equal(elements.get('color-scheme-meta').getAttribute('content'), 'light dark');
  elements.get('theme-toggle').listeners.click();
  assert.equal(elements.get('color-scheme-meta').getAttribute('content'), 'light');
  elements.get('theme-toggle').listeners.click();
  assert.equal(elements.get('color-scheme-meta').getAttribute('content'), 'dark');
  elements.get('theme-toggle').listeners.click();
  assert.equal(elements.get('color-scheme-meta').getAttribute('content'), 'light dark');

  // Verify dependency syncing when upload, index_file, and follow_symlinks are off.
  assert.equal(elements.get('mkdir').disabled, true);
  assert.equal(elements.get('pastebin').disabled, true);
  assert.equal(elements.get('on_duplicate_files').disabled, true);
  assert.equal(elements.get('spa').disabled, true);
  assert.equal(elements.get('show_symlink_info').disabled, true);

  elements.get('upload').checked = true;
  elements.get('upload').listeners.change();
  assert.equal(elements.get('mkdir').disabled, false);
  assert.equal(elements.get('pastebin').disabled, false);
  assert.equal(elements.get('on_duplicate_files').disabled, false);

  elements.get('index_file').value = 'index.html';
  elements.get('index_file').listeners.input();
  assert.equal(elements.get('spa').disabled, false);

  elements.get('follow_symlinks').checked = true;
  elements.get('follow_symlinks').listeners.change();
  assert.equal(elements.get('show_symlink_info').disabled, false);

  // Verify config save includes CSRF header and persists new fields.
  elements.get('title').value = 'Updated title';
  elements.get('workers').value = '6';
  elements.get('pastebin').checked = true;
  await elements.get('config-form').listeners.submit({preventDefault() {}});
  assert.equal(config.title, 'Updated title');
  assert.equal(config.workers, 6);
  assert.equal(config.pastebin, true);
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
  console.log(`PASS ${pagePath}: proxy paths, CSRF header, service controls, dirs, and dependencies OK`);
}

(async () => {
  for (const pagePath of ['/miniserve', '/miniserve/', '/', '/index.html', '/cgi-bin/', '/cgi-bin/qpkg.cgi?name=miniserve-qnap']) {
    await checkPage(pagePath);
  }
})().catch(error => {
  console.error(error);
  process.exitCode = 1;
});
