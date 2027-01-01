# SemVer 判定细则、变更日志范例与边界场景

本文档作为 `version-release` Skill 的按需参考手册，覆盖 SemVer 边界判定、高质量中文变更说明撰稿规范与特殊发版场景命令。

---

## 一、SemVer 2.0.0 完整判定矩阵

| 当前阶段 | 改动类型 | 递增级别 | 示例 | 必须说明 |
| --- | --- | --- | --- | --- |
| `0.x.y` | Bug 修复、性能优化、样式微调、构建/打包修复、安全修复 | `patch` | `0.1.0 -> 0.1.1` | 使用 `### 修复` / `### 优化` / `### 安全` |
| `0.x.y` | 新增面向用户功能、显著 UI/能力演进 | `minor` | `0.1.1 -> 0.2.0` | 使用 `### 新增` / `### 变更` |
| `0.x.y` | 破坏性变更（不兼容配置字段、CLI 参数移除、协议不兼容变更） | `minor` | `0.1.4 -> 0.2.0` | 必须在 `### 破坏性变更` 明确旧/新写法及迁移步骤；**不得擅自升至 `1.0.0`** |
| `0.x.y` | 正式稳定首版发布 | `major` | `0.x.y -> 1.0.0` | **仅限用户明确要求**，执行时传入 `--version 1.0.0` 或 `--bump major --allow-major-from-zero` |
| `>= 1.0.0` | 向后兼容的 Bug 修复与性能优化 | `patch` | `1.2.3 -> 1.2.4` | — |
| `>= 1.0.0` | 向后兼容的新功能 | `minor` | `1.2.3 -> 1.3.0` | — |
| `>= 1.0.0` | 不兼容的破坏性变更 | `major` | `1.2.3 -> 2.0.0` | 必须写入 `### 破坏性变更` 并提供迁移指引 |
| 任意阶段 | 纯文档（`docs:`）、纯测试（`test:`）、无行为变化的内部重构/格式化 | **不发版** | 保持不变 | 仅提交常规 commit，不改版本号、不写 `CHANGELOG.md`、不打 Tag |

---

## 二、标准中文分类与撰稿范例

`scripts/version.mjs` 仅接受以下 7 个标准中文小节标题（建议按此优先级排序，仅保留本次非空小节）：

1. `### 破坏性变更` — 不兼容配置/CLI/接口变化与迁移方法
2. `### 新增` — 面向用户或插件开发者的新功能
3. `### 变更` — 现有功能行为或交互调整
4. `### 修复` — Bug 修复与稳定性问题解决
5. `### 优化` — 性能提升、体积缩减或体验打磨
6. `### 移除` — 正式下线的旧功能或配置项
7. `### 安全` — 权限、凭据、沙箱或依赖安全加固

### 高质量范例（推荐）

```markdown
### 破坏性变更
- **工作流配置**：`workflow.zf.yaml` 中的 `timeout` 字段更名为 `timeout_seconds`；现有工作流需将旧键名替换为新键名后方可运行。

### 新增
- **桌面端**：设置弹窗新增语言与密度即时切换，无需重启应用即可生效。

### 修复
- **远端连接**：修复 SSH 隧道重连后未恢复事件流订阅的问题。
```

### 低质量反例（避免）

```markdown
### Fixed                          # ❌ 禁止使用英文分类标题
- fix bug in App.tsx (a1b2c3d)     # ❌ 禁止裸英文、内部源码文件名与 commit hash
- misc improvements                # ❌ 禁止空洞无信息量描述
```

---

## 三、特殊发版场景操作指南

### 1. 预发布版本（`alpha` / `beta` / `rc`）

仅当用户明确要求发布候选版本时使用 `--version` 指定：

```bash
node scripts/version.mjs release --version 0.2.0-rc.1 --notes-stdin <<'EOF'
### 新增
- **编排工坊**：提供新一代画布自动布局与正交避障连线预览体验。
EOF
```

从 `0.2.0-rc.1` 毕业转正为 `0.2.0` 时，执行 `--bump patch` 或 `--version 0.2.0` 均可正常升至 `0.2.0`。

### 2. 消费 `CHANGELOG.md` 的 `[Unreleased]` 区块

若跨多个工作阶段已逐步把变更整理进 `CHANGELOG.md` 的 `## [Unreleased]` 区块，可在最终收尾时直接消费并自动清空 `[Unreleased]`：

```bash
node scripts/version.mjs release --bump minor --from-unreleased
```

### 3. 仓库首次基线初始化（仅无任何 `v*` Tag 时可用）

```bash
node scripts/version.mjs release --version 0.1.0 --init-baseline --notes-stdin <<'EOF'
### 新增
- **核心**：初始化 ZeroFlow 基线版本。
EOF
```

仓库一旦存在任意合法 `v*` Tag，`--init-baseline` 会自动失效以防误用。

### 4. 独立版本化资产（`official-plugins/*/zfw.toml`）

`official-plugins/superpowers/zfw.toml`（如 `7.0.0`）与 `official-plugins/research-synthesis/zfw.toml`（如 `1.0.0`）拥有独立于 ZeroFlow 宿主的版本号：
- 当某次改动同时涉及宿主与官方 `.zfw` 工作流插件时：先按该 `.zfw` 插件自身 SemVer 更新其 `zfw.toml` 并纳入**业务 commit**；
- 然后运行 `node scripts/version.mjs release` 升级 ZeroFlow 主版本号，并在 `CHANGELOG.md` 的 `### 变更` / `### 新增` 中注明对应官方工作流插件的同步升级；
- 严禁把 `zfw.toml` 的版本号覆盖为 ZeroFlow 主版本号。

### 5. 特性分支 / Worktree 发版注意事项

- 在独立特性分支或 Git Worktree 中收尾发版时，本地 Tag `vX.Y.Z` 会指向该分支上的 `chore(release): vX.Y.Z` 提交。
- 若后续计划将该分支 rebase 到 `main`（会重写提交 SHA），请先完成合并/变基后再发版，或在向用户汇报时明确指出当前 Tag 所在分支，避免 Tag 指向孤立提交。
- 若发版过程中意外中断导致工作区残留未提交修改，可用 `git checkout -- .` 恢复后重新排查，切勿手工拼凑半成品提交。
