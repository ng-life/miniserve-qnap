# Miniserve for QNAP

[![Build x86_64 QPKG](https://github.com/ng-life/miniserve-qnap/actions/workflows/main.yml/badge.svg)](https://github.com/ng-life/miniserve-qnap/actions/workflows/main.yml)
[![GitHub release](https://img.shields.io/github/v/release/ng-life/miniserve-qnap)](https://github.com/ng-life/miniserve-qnap/releases/latest)

面向 QNAP QTS / QuTS hero x86_64 NAS 的 Miniserve QPKG。应用内置：

- 官方 **Miniserve 0.35.0** `x86_64-unknown-linux-musl` 静态二进制（启动时自动检测真实版本号）；
- 静态链接的 Rust 管理服务（`v1.3.0`），基于 QDK `2.5.4` 严格打包并支持卷迁移（`QPKG_VOLUME_SELECT="3"`）；
- **纯 QTS 管理员免二次登录鉴权**：后端校验同源 `NAS_SID` Cookie（经本机回环 `authLogin.cgi` 核验 `authPassed=1` 且 `isAdmin=1`，按会话缓存 30 秒），未登录返回 `401`（无 Basic 弹窗）、非管理员返回 `403`，所有变更接口强制校验 `X-Miniserve-QNAP: 1` 防 CSRF；
- **Liquid Glass 多页中文控制台（一个菜单一个页面）**：自适应浅色 / 深色双模式（顶部支持自动 / 浅色 / 深色切换，兼容 QTS 1178×600 桌面窗口），拆分为 8 个独立页面（概览、共享与网络、上传与写入、外观与目录、访问与安全、协议与高级、运行日志、关于），覆盖 Miniserve 0.35.0 全部可配置运行参数：
  - **共享与网络**：目录或单文件图形化选择（兼容 QTS `/share/*` 符号链接目录）、主/附加监听接口（`-i`）、默认端口 **`25006`**、工作线程数（`--workers` 1–64）、页面标题、路由前缀与随机 6 位路由（`--random-route` 自动捕获显示）、外部文件 URL（`--file-external-url`）、默认开启“跟随符号链接”（`--no-symlinks` / `--show-symlink-info`）；
  - **上传与写入**：文件上传与限定目录（`--upload-files`）、目录创建（`--mkdir`）、文本快贴（`--pastebin`）、重名策略（`--on-duplicate-files`）、网页并发（`--web-upload-files-concurrency`）、文件权限（`--chmod`）、自定义临时目录（`--temp-directory`，默认私有 `var/upload-tmp` 并禁止指向 `/tmp`）、媒体类型筛选（`-m` / `-M`）、文件删除与限定目录（`--rm-files`）；
  - **外观与目录**：浅/深双主题（`--color-scheme` / `--color-scheme-dark`）、排序字段与方向、目录优先（`--dirs-first`）、目录大小统计（`--directory-size`）、隐藏文件（`--hidden`）、大小显示（`--size-display`）、索引文件、SPA 模式（`--spa`）、美观 URL（`--pretty-urls`）、禁用目录列表（`--disable-indexing`）、二维码（`--qrcode`）、`README.md` 渲染（`--readme`）、wget 页脚、隐藏版本/主题选择器；
  - **访问与安全**：HTTP Basic 主账号 + 多账号 SHA-256/SHA-512 哈希列表（内置纯本地 SHA-256 生成器，兼容 HTTP 访问）、TLS 证书与私钥文件选择（`--tls-cert` / `--tls-key`，自动切换 `https://` 链接）；
  - **协议与高级**：ZIP / TAR.GZ / TAR 打包下载、只读 WebDAV（`--enable-webdav`）、HTTP 响应压缩（`--compress-response`）、`--verbose` / `--quiet` / `--log-color`（日志自动剥离 ANSI 序列）及多条自定义响应头（`--header`）；
- 配置校验、原子写入、失败自动回滚、启停/重启控制、Miniserve 内置 `/__miniserve_internal/healthcheck` 就绪检测、日志关键词搜索与级别筛选；
- 使用 Miniserve 0.35.0 内嵌的官方标识作为 QTS App Center 图标，并提供 QNAP 所需的 64 px、80 px 和禁用状态版本。

## 端口与代理

- `8090`：仅监听 NAS 本机 `127.0.0.1:8090`，作为 QTS HTTP 代理的管理后端；
- `25006`：默认文件共享端口，可在控制台“共享与网络”页修改。

管理控制台通过 QTS HTTP 代理挂载在 `/miniserve/`，生命周期脚本会在启动时安全写入并校验（`apache_proxy -t` 失败自动回滚）`/etc/app_proxy.conf` 中的托管规则，卸载时由 `PKG_POST_REMOVE` 自动清理。后端强制仅监听 `127.0.0.1:8090`，即使传入其他 `--listen` 地址也会拒绝启动；前端始终使用绝对路径 `/miniserve/api/...` 并附带 CSRF 请求头，后端同时兼容保留或剥离 `/miniserve` 前缀以及前导双斜杠。健康检查端点 `/healthz`（支持 `?echo_pid=1` 校验当前进程 PID）仅用于确认管理服务存活。

文件共享可使用独立的可选 HTTP Basic 主账号以及 SHA-256/SHA-512 哈希多账号（以 `0600` 保存在 `var/config.json` 与 `var/auth.txt`，状态 API 永不返回明文密码）。

## 本地构建

在 `x86_64` Linux 构建机上需要 QDK `2.5.4`、Rust（含 `x86_64-unknown-linux-musl` target）、`fakeroot`、`file`、`musl-tools`、`curl`、Python 3 和 Node.js：

```bash
sudo apt install curl fakeroot file musl-tools
rustup target add x86_64-unknown-linux-musl
./scripts/build.sh
```

`scripts/build.sh` 会自动执行：

1. `scripts/prepare-assets.sh`：下载并校验固定 SHA-256 的 `miniserve 0.35.0` 静态二进制；
2. `cargo fmt --check`、`cargo clippy --locked --all-targets -- -D warnings`、`node scripts/test-proxy-paths.cjs`、`cargo test --locked`；
3. 编译静态链接 `x86_64-unknown-linux-musl` 管理服务并经 `ldd` 确认无动态依赖；
4. `sh -n` / `bash -n` 与无 `nohup` 兼容性检查；
5. `scripts/smoke-test.sh`：端到端验证 mock QTS `authLogin.cgi` 鉴权、CSRF 拦截、目录浏览、文件上传 `var/upload-tmp`、自定义响应头、只读 WebDAV `PROPFIND`、配置冲突回滚、残留 `(deleted)` 进程接管与启停生命周期；
6. `fakeroot qbuild --build-arch x86_64 --strict` 打包并生成 `.qpkg` 与 `.md5`，再由 `scripts/verify-qpkg.sh` 审计元数据、载荷属主/权限、必备清单与静态链接。

构建结果位于 `build/`。可以在 QTS App Center 中选择“手动安装”，上传生成的 `.qpkg`。

GitHub Actions 会在每次推送和 Pull Request 时执行上述完整检查并上传 x86_64 Artifact。推送与 `QPKG_VER` 对应的标签（例如 `v1.3.0`）时，会自动创建 GitHub Release 并附加 `.qpkg` 与 MD5 文件。

## 下载与安装

从 [最新 Release](https://github.com/ng-life/miniserve-qnap/releases/latest) 下载 `miniserve-qnap_*_x86_64.qpkg`，然后在 QTS App Center 中开启允许未签名应用并选择“手动安装”。

## 安装后目录

QPKG 安装目录中的 `var/` 权限为 `0700`，其中 `var/config.json`、`var/auth.txt`、`var/manager.pid`、`var/manager.log` 权限为 `0600`；启用上传时默认使用 `var/upload-tmp/`（权限 `0700`）存放上传临时文件。旧版本的 `var/admin-auth.txt` 会在安装或启动时自动清理；卸载应用时会随应用一并删除。新安装默认共享目录为 `/share/Public`，默认端口 `25006`，默认开启“跟随符号链接”，默认关闭上传、删除与快贴。

发布的 QPKG 当前没有 QNAP 官方代码签名，QTS 手动安装时可能显示第三方/未签名提示。请从本仓库 Release 下载并核对随附校验值。

## 上游与许可

- Miniserve: <https://github.com/svenstaro/miniserve>（MIT）
- QDK: <https://github.com/qnap-dev/QDK>（GPL）

本项目的管理服务和界面采用 MIT 许可。
