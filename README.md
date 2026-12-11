# FE Packing

**FE Packing** 是一款面向 Windows 的前端多项目、多环境隔离构建与原子发布桌面工作台（基于 **Tauri 2 + Vue 3 + TypeScript + Rust**）。

## 核心特性

- **项目批量管理与置顶**：支持单选/多选目录或父级工作目录一键扫描前端项目，自动识别 `pnpm` / `npm` 与 `favicon.png`，支持常用项目图钉置顶与 `Ctrl+K` 全局快速切换。
- **隔离构建（Git Worktree）**：基于临时 `git worktree` 按精准 Commit SHA 与所选分支打包，绝不修改、污染本地正在开发的 Git 工作区；完整记录任务终端日志并归档 `.tar.gz` 产物及文件级 SHA256 清单。
- **Git 远端状态对比与同步**：实时展示本地分支相对远端的领先/落后提交数（`ahead / behind`），支持一键「对比远端」及「拉取/推送」同步。
- **原子部署与秒级回滚**：通过 SSH/SFTP 将产物传至 `-temp` 临时目录并完成完整性校验，再原子轮换到正式目录并保留 `-bak` 备份目录；支持一键回滚到上一版本，以及自动扫描服务器 Nginx 配置中的 `root` / `alias` 路径。
- **安全凭据与导入导出**：SSH 密码与密钥通过 **Windows DPAPI** 加密存储于本地 SQLite；支持按口令 `AES-GCM + PBKDF2` 加密导出整套项目/服务器配置 JSON，兼容 FinalShell 服务器 JSON 导入。
- **双通道通知推送**：支持 Windows 系统级桌面 Toast 通知，以及 **企业微信智能机器人（长连接 API 模式）** / 群机器人 Webhook，部署或回滚完成后自动发送 Markdown 战报（内置长连接监听自动捕获会话 ID）。
- **版本展示与 GitHub 在线更新**：顶部展示当前版本号，支持拉取 GitHub Releases 完整更新日志、SHA256 校验包完整性，以及绿色便携版自替换重启 / 安装包一键升级。

## 数据存储说明

所有本地配置、产物归档与任务日志均独立存放在 Windows 应用数据目录，程序本体更新升级不会丢失配置：

```text
%LOCALAPPDATA%\com.fepacking.desktop\
├── fe-packing.db
├── artifacts\
├── worktrees\
└── logs\
```

## 本地开发与构建

### 环境要求

- Windows 10 / 11（含 Edge WebView2 Runtime）
- Node.js 20+ & pnpm
- Rust（stable）
- 本机环境中的 `git`、`node`、`pnpm` / `npm`

### 常用命令

```bash
# 安装前端依赖
pnpm install

# 启动开发模式
pnpm tauri dev

# 运行后端单元测试与前端类型检查
cd src-tauri && cargo test
pnpm typecheck

# 打包正式版（生成绿色便携版 .exe 与 NSIS 安装包）
pnpm tauri build --bundles nsis
```

## 自动发版流程

仓库已内置 [release.yml](.github/workflows/release.yml) GitHub Actions 工作流：

1. 更新 `package.json`、`src-tauri/Cargo.toml`、`src-tauri/tauri.conf.json` 中的版本号。
2. 提交代码并推送版本标签：

```bash
git tag v1.0.1
git push origin v1.0.1
```

3. GitHub Actions 将在 `windows-latest` 上自动执行测试、编译便携版与 NSIS 安装包、生成 `SHA256SUMS.txt` 并发布 Release，客户端即可在软件内检测到新版本与更新日志并完成在线升级。

## License

[MIT](./LICENSE)
