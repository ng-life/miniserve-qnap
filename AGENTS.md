# AGENTS.md

`miniserve-qnap` 将官方 `miniserve`（当前固定为 `v0.35.0` `x86_64-unknown-linux-musl`）与静态链接的 Rust/Axum 管理控制台打包为适用于 QNAP QTS / QuTS hero (`x86_64`) 的 `.qpkg` 套件。

## 目录结构

- `src/main.rs`：管理服务主程序（配置归一化/校验、原子写入与失败回滚、`miniserve` 子进程监督与就绪探测、目录浏览 `/api/dirs`、启停/重启、日志缓冲与 QTS 鉴权/CSRF 中间件）。
- `src/qts_auth.rs`：纯 QTS `NAS_SID` 会话校验器（基于 `hyper` HTTP/1.1 回环请求 `authLogin.cgi`，30 秒内存缓存，不缓存瞬时错误）与可复用的 `http_get_ok` 探针。
- `shared/index.html`：内嵌到管理服务二进制中的单页中文控制台（`include_str!("../shared/index.html")`）。
- `shared/miniserve-qnap.sh`：POSIX `/bin/sh` 服务生命周期脚本（启停、QTS `Web Access Port` 探测、`/etc/app_proxy.conf` 安全托管与回滚）。
- `package_routines`：QDK 安装与卸载回调（`pkg_post_install` 归一化属主/权限并清理旧 `var/admin-auth.txt`，`PKG_POST_REMOVE` 清理托管代理块）。
- `data-package-adaptor.sh`：QDK 打包阶段由 `qbuild` source 执行，归一化载荷权限为 `0755` 且属主为 `0:0`。
- `qpkg.cfg`：QPKG 元数据（`QPKG_VER`、`QPKG_PROXY_PATH="/miniserve/"`、`QPKG_VOLUME_SELECT="3"`）。
- `scripts/`：
  - `prepare-assets.sh`：下载、SHA-256 校验并验证静态链接的 `miniserve` 二进制。
  - `build.sh`：完整本地校验、编译、冒烟测试、打包与包体审计流水线。
  - `test-proxy-paths.cjs`：在多种 QTS URL 下执行 `shared/index.html` 脚本，验证 `/miniserve/api/` 前缀、CSRF 请求头、启停控制、目录浏览与开关依赖联动。
  - `smoke-test.sh`：使用本地 mock `authLogin.cgi` 端到端测试 QTS 鉴权、CSRF 拦截、目录浏览、文件上传 `var/upload-tmp`、只读 WebDAV `PROPFIND`、冲突回滚及生命周期脚本。
  - `verify-qpkg.sh`：审计 `.qpkg`/`.md5`、代理元数据、载荷属主/权限、必备文件清单与静态链接。
- `.github/workflows/main.yml`：CI 构建校验与 `v*` 标签自动发布工作流（固定 QDK `2.5.4` 与 SHA-256）。

## 常用命令

```bash
./scripts/prepare-assets.sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
node scripts/test-proxy-paths.cjs
sh -n shared/miniserve-qnap.sh package_routines data-package-adaptor.sh && bash -n scripts/*.sh
./scripts/smoke-test.sh x86_64/bin/miniserve-qnap-manager x86_64/bin/miniserve
./scripts/build.sh
```

## 关键架构与安全约束

1. **QTS 兼容性与进程监督**：
   - `shared/miniserve-qnap.sh`、`package_routines` 和 `data-package-adaptor.sh` 必须严格兼容 POSIX `/bin/sh`，**严禁使用 `nohup`**。
   - `qpkg.cfg` 中的 `QPKG_PROXY_PATH="/miniserve/"` 必须保留尾部 `/`，并在 `src/main.rs` 保留 `normalize_request_path`（`canonicalize_request_path`）中间件与非 API/静态资源的 UI 回退。
   - `shared/miniserve-qnap.sh` 的启动就绪循环只因 `! kill -0 "$MANAGER_PID"` 中断，且 `manager_identity_matches` 同时比对 `readlink -f` 真实路径；清理 `/etc/app_proxy.conf` 须使用 POSIX `awk`（避免 GNU `sed` `\?`/`\+`）。
   - 对 `/etc/app_proxy.conf` 的修改必须先经 `apache_proxy -t` 校验（支持无 `RewriteEngine` 基础回退）并在失败时回滚。
   - `x86_64/bin/miniserve` 与 `x86_64/bin/miniserve-qnap-manager` 必须均为静态链接（CI 与 `verify-qpkg.sh` 通过 `ldd` 强制检查）。
   - 子进程启动时设置 `PR_SET_PDEATHSIG(SIGTERM)` 与 `kill_on_drop(true)`，通过 `miniserve` 内置 `/__miniserve_internal/healthcheck` 判断就绪；`/healthz` 反映管理服务自身存活，避免因 `miniserve` 配置错误导致管理控制台不可访问。

2. **认证与 CSRF 防护**：
   - 管理服务仅允许监听 `127.0.0.1`。
   - 除 `/healthz` 和 `/miniserve/healthz` 外，所有路由均须通过 `NAS_SID` 校验（`authPassed=1` 且 `isAdmin=1`）；未登录返回 `401`（绝不返回 `WWW-Authenticate: Basic`），非管理员返回 `403`。
   - 所有非 `GET`/`HEAD`/`OPTIONS` 的变更请求必须携带 `X-Miniserve-QNAP: 1`。
   - 状态接口永不返回 `config.password` 明文。

3. **运行时隐私与 QTS 存储保护**：
   - 运行时目录 `var/` 权限 `0700`，配置与凭据文件 `0600`。
   - 启用文件上传时必须通过 `--temp-directory` 将临时目录指向 `var/upload-tmp`（`0700`），避免写满 QTS `/tmp` 内存盘。
   - `route_prefix` 必须将 `"/"` 归一化为空字符串并去除子路径末尾 `/`，防止 `miniserve` 生成 `//__miniserve_internal/...` 资源路径。
   - `color_scheme_dark` 默认 `"ayu-dark"`（支持 `"same"` 跟随 `color_scheme`），避免系统深色模式下被 `miniserve` 默认的 `archlinux` 覆写。

4. **打包与版本约定**：
   - 打包须通过 `fakeroot qbuild --build-arch x86_64 --strict`，所有载荷条目属主 `0:0`、权限 `0755`，禁止包含 `.gitkeep`。
   - 发布新版本时同步更新 `qpkg.cfg` 的 `QPKG_VER` 与 `Cargo.toml`/`Cargo.lock` 的 `version`，Tag 格式为 `v<QPKG_VER>`。
   - 面向用户的错误与提示信息使用简体中文。
   - 上游二进制与打包输出（`target/`、`build/`、`x86_64/bin/*`、`*.tmp`）由 `.gitignore` 忽略，不要提交到仓库。
