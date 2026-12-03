# GitFrost

跨平台 Git 桌面客户端，对标 Fork。Rust 内核 + Tauri 2 + React，目标三端（Windows / macOS / Linux）。

> **当前状态：P1 进行中（v0.2.2）。** P0 的日常循环（改动 → 暂存 → 提交 → 同步）已跑通，克隆、暂存栈、标签、合并 / 变基 / 拣选与冲突解决也已接上。功能进度见 `ChangeLog.txt`。

## 设计取向

三条结构性红线，写在代码里也写在这里：

1. **UI 不持有 Git 真相。** 仓库状态只存在于 Rust 侧，前端拿到的是只读快照，不自己推算「提交后分支应该在哪」。
2. **读走 git2，写走 git CLI。** libgit2 不执行 Git hooks（这是上游设计取向，不是配置问题），而 hooks 静默失效在团队仓库里是数据事故级问题。高频读操作走 libgit2 才能保住性能。
3. **长任务全部异步 + 可取消。** clone / fetch / push / rebase 一律任务句柄 + 进度事件，不阻塞 IPC。

## 技术栈

| 层 | 选型 | 版本 |
|---|---|---|
| 桌面外壳 | Tauri | 2.13 |
| 前端 | React · TypeScript · Vite | 19 · 7.0 · 8.4 |
| Git 读引擎 | git2（libgit2 1.9.x 绑定） | 0.21 |
| Git 写通道 | 用户自带的 `git` 可执行文件 | ≥ 2.30 |
| 工具链 | Rust stable（edition 2024） | ≥ 1.90 |

## 目录结构

```
GitFrost/
├─ Cargo.toml                 # workspace：crates/* + src-tauri
├─ rust-toolchain.toml        # stable + rustfmt / clippy
├─ package.json               # 前端脚本与依赖
├─ src/                       # React UI
│  ├─ App.tsx                 # 仓库打开页（当前唯一视图）
│  ├─ components/             # 提交图、变更列表、diff 面板、分支侧栏、克隆 / 暂存 / 标签、语言切换
│  ├─ i18n/                   # 语言包（zh-CN / en-US）+ t() / useLocale()
│  ├─ lib/ipc.ts              # invoke 封装、DTO 类型、错误归一
│  ├─ lib/errors.ts           # 错误码 → 本地化文案
│  ├─ lib/time.ts             # 相对 / 绝对时间格式化（Intl）
│  └─ styles.css
├─ crates/
│  ├─ gitfrost-core/          # 领域层：错误模型（不依赖 Tauri）
│  ├─ gitfrost-git/           # 引擎适配：仓库读取、分支、分页历史、状态、diff 与暂存
│  ├─ gitfrost-graph/         # 提交图 lane 分配算法（纯逻辑，可单测）
│  ├─ gitfrost-diff/          # unified diff 解析、hunk 模型、patch 重组（纯逻辑）
│  └─ gitfrost-ipc/           # 跨语言契约（camelCase）
└─ src-tauri/                 # 窗口、命令装配、图标、capability
```

`crates/` 刻意不依赖 Tauri，将来可以直接复用它做一个 `gitfrost-cli`，单测也不必拉起 WebView。

## 已实现

| 能力 | 说明 |
|---|---|
| 打开仓库 | 选中目录后 `Repository::discover`，**仓库内任意子目录都能向上找到 `.git`** |
| 仓库概览 | 分支、HEAD 短 sha / 标题 / 时间、上游、ahead / behind、裸仓库与空仓库识别 |
| 工作区计数 | staged / unstaged / untracked / conflicted 四类统计 |
| 远端与分支 | 远端 URL 列表、本地分支数、标签数 |
| 分支侧栏 | 本地分支列表（上游 / ahead-behind / tip 提交），点击切换；新建 / 重命名 / 删除走 git CLI |
| 提交图 | 分页历史（默认 200 条/页）+ lane 分配 + Canvas 绘制，分叉与合并、分支 / tag / 远端徽标、滚到底自动翻页 |
| 历史分页加速 | 按 HEAD 缓存的布局前缀（重复窗口零 git 调用）+ 预取 + 单文件 commit-graph 一键生成；仓库面板显示提交图覆盖的提交数 |
| 变更列表 | 右侧三栏里的文件清单：已暂存 / 未暂存分组，状态徽标（A/M/D/R/T/U/!）、重命名原路径、单行暂存与整组暂存 |
| diff 查看 | 统一 diff：双行号、增删背景色、hunk 头与所属函数；二进制 / 超大文件降级为提示，不渲染 |
| 暂存 | 文件级 `git add -A` / `git restore --staged`；**hunk 级** `git apply --cached [--reverse]`，与 `git add -p` 同一机制 |
| 提交 | `git commit -F -`（消息走 stdin）；**钩子、GPG 签名、LFS 全部按仓库配置生效**；支持 amend 并自动填入上一条信息 |
| 远程同步 | fetch / pull / push，stderr 进度**流式**回传并可取消（真的 kill 子进程）；pull 只做快进，分叉时报错而不是偷偷造 merge |
| 克隆 | 从远端复制仓库：URL + 父目录 + 目录名（从 URL 推导、可改）+ 可选分支 / 浅克隆深度；进度流式回传、可取消，**失败或取消会清掉本次创建的目录** |
| 暂存栈 | 保存当前改动（可含未跟踪文件）、应用 / 取出 / 删除；`stash@{n}` 越界报 `stashEmpty` 而不是内部错误，冲突时条目保留 |
| 标签 | 列表按时间倒序，区分注解 / 轻量；新建（填了注解就是注解标签）、删除、单个推送；删除只动本地，远端副本不动 |
| 合并 / 变基 | 分支侧栏一键「合并到当前分支」或「把当前分支变基到它」；冲突时**停在冲突上并报出状态**，不在背后造 merge commit |
| 拣选 | 提交图右键拣选某条提交到当前分支，支持一次多条（按最旧到最新） |
| 逐行追溯 | diff 面板一键 blame：按提交分组的逐行归属，显示短 sha / 作者 / 时间 / 标题；可指定版本，二进制与超大文件降级提示 |
| 交互式变基 | 提交图右键「重放某提交之后的提交」：重新排序、改信息（reword）、合并（squash / fixup）、删除（drop），执行前二次校验区间 |
| 冲突解决 | 三栏对照（共同祖先 / 我们 / 他们）；取一边、或改完后标记已解决；二进制与超大文件降级提示；删除类冲突也能正确表达 |
| 操作推进 | 一个横幅统管 continue / skip / abort，前端不需要知道卡在哪种操作上；进度显示到第几步 |
| 设置 | git 可执行文件可手填 / 浏览 / 从本机检测结果里挑，保存前真的跑一次 `--version` 验证 |
| 最近打开 | 本地持久化 8 条，路径失效自动剔除 |
| git 版本探测 | 解析 `git --version`，低于 2.30 时禁用写操作并提示升级；路径可在设置里固定 |
| 多语言 | 界面文案全部走 JSON 语言包，中 / 英一键切换并记忆；错误按 `code` 本地化，git 原始报错降级为技术细节 |

## 提交图是怎么画的

三条决定成败的细节，写在代码里也写在这里：

1. **lane 状态机在 Rust 侧。** `GraphLayout` 按拓扑序遍历，`lanes[i]` 记「这条 lane 正在等哪个 oid」：首父继承当前 lane，次父开新 lane，父提交若已有 lane 在等它就画汇聚边并释放本 lane。每行输出 `lane` / `colorIndex` / `below` / `edges`，前端不推算任何几何。
2. **颜色跟着分支走，不跟着列号走。** 颜色取 lane 首次分配时的序号，lane 回收后重新取色。按列号上色是滚动时整张图变色的经典翻车点。
3. **只画视口。** Canvas 位图高度等于视口高度并随滚动平移，行只渲染视口 ±8 行；翻页按 offset 追加，`below` 里的 lane 保证贯穿线在分页边界也连续。

「每次分页都从 HEAD 重放 lane 状态，深跳 O(offset)」曾经是这里的已知代价，P1 已用布局前缀缓存 + 预取解决，见「历史分页为什么快」。

## diff 与 hunk 级暂存是怎么做的

1. **读走 `git diff`，不走 libgit2。** 单文件 diff 会应用 `.gitattributes` 里的过滤器（LFS、CRLF 转换），这些在 libgit2 里得自己重实现；一个文件一次进程，开销可以接受。未跟踪文件没有 diff 输出，改用内容合成一份全新增的 patch。
2. **解析与重组都在 `gitfrost-diff`。** 每个 hunk 的原文本原样保留，暂存时用 `header + 选中 hunk` 重新拼出补丁——`git apply` 自己会处理跳行产生的偏移，不需要重写 hunk 头。
3. **写走 CLI。** 整个文件用 `git add -A` / `git restore --staged`；单个 hunk 用 `git apply --cached`（取消暂存加 `--reverse`），就是 `git add -p` 的内部机制，过滤器与 hooks 天然生效。空仓库没有 HEAD，取消暂存降级为 `git rm --cached`。
4. **后端无状态。** 暂存请求只传 `(path, hunkIndex)`，后端重新读 diff 再取那一段。文件在两步之间被改过时，`git apply` 报错映射成 `outOfDate`，前端提示刷新——比信任前端上传的补丁安全。

降级阀值写在 `gitfrost-diff` 里，不由 UI 决定：单文件 > 2 MB 或 > 20000 行只给统计，二进制文件不给 hunk。新增 / 删除文件只能整文件暂存（反向应用单个 hunk 会把 index 推进一个无法检出的状态）。

## 提交与远程操作是怎么做的

1. **提交只走 CLI，消息只走 stdin。** `git commit -F -` 把提交信息从管道喂进去：多行、中文、以 `#` 开头的行都不需要任何 quoting，`pre-commit` / `commit-msg` 钩子、`commit.gpgsign`、`core.hooksPath`、LFS 全部按仓库自己的配置跑。用 libgit2 提交就得上这些钩子，那是 Fork 级客户端最容易做到「看着能用、实际绕过团队流程」的地方。
2. **进度是真的流出来的。** fetch / push 的进度打在 stderr 上，而且用 `\r` 刷新同一行；读取时按字节同时切 `\n` 与 `\r`，逐行回传，前端按 120ms 节流渲染。取消不是「忽略结果」，而是设置令牌后 **kill 子进程** —— 一个停不下来的传输和崩溃没有区别。
3. **pull 只做 `--ff-only`。** 分叉时宁可返回 `diverged` 让用户去处理，也不在背后替他造一个 merge commit —— 合并是另一件事，由用户在分支侧栏明确发起。
4. **推送先接上游。** 分支没有 upstream 时自动 `--set-upstream`；被远端拒绝映射成 `rejected`，凭据问题映射成 `authFailed`（GitFrost 不弹密码框，交给 git 的凭据助手 / SSH）。
5. **失败原因可能打在 stdout 上。** `git commit` 的 `nothing to commit` 走 stdout，stderr 只剩 warning —— 错误映射先认 stderr，认不出再认 stdout，否则「没东西可提交」会被报成内部错误。
6. **状态回读走 libgit2。** 提交后的 oid、分支，同步后的 upstream / ahead / behind 都重新读，不解析 git 的人类可读输出。

## 克隆、暂存与标签是怎么做的

1. **克隆的失败清理只碰自己创建的目录。** git 拒绝往非空目录克隆，所以一次中断的克隆会让之后每次重试都报一个与真实原因无关的错——失败或取消时删掉本次新建的目录。已存在的目录可能装着用户文件，绝不动。
2. **stash 的身份不是名字而是位置。** `stash@{0}` 会随增删移位，所以每次操作前先确认目标存在，结束后整表重读，不做增量修补；不存在报 `stashEmpty`，因为重复点「取出」是正常操作，不是 bug。
3. **读取用不可见分隔符。** `git stash list --format` 的字段用 ASCII 单元分隔符（`0x1f`）拼，用户的说明里出现引号、竖线或制表符也拆不错。
4. **标签不用额外开关区分注解与轻量。** 填了注解就是 `git tag -a`，留空就是 `git tag`——和命令行一致，两个控件描述一个决定只会让人选错。推送一次只推一个 tag：`--tags` 会把本地实验一起发出去。

## 合并与冲突解决是怎么做的

1. **操作状态交给 libgit2 判定，细节再读标记文件。** `Repository::state()` 已经编码了 `MERGE_HEAD`、`rebase-merge`、`rebase-apply`、`CHERRY_PICK_HEAD` 之间的优先级，自己探测那堆标记只会和它分叉。但进度、原分支名、用户写下的 rebase 目标只存在于文件里，所以两者都用。
2. **冲突是结果，不是错误。** git 用退出码报告冲突，可操作还活着、用户有事要做。折叠成 `Err` 会让每个调用方都得特判一个码并丢掉随它返回的状态快照；这里返回 `OperationOutcome`，冲突只是其中一个字段。
3. **冲突判定只看 index。** 「停止在冲突上」的准确定义是 index 里存在未合并条目，不是 git 打印了 `CONFLICT`。匹配英文输出会在换 `LC_ALL` 或换 git 版本时失效——尽管这个项目本来就被迫在错误映射里做了一件类似的事。
4. **三方内容来自 index，不是工作区。** 此刻工作区里是 git 写的冲突标记，拿它做对照毫无意义。stage 1 / 2 / 3 分别是共同祖先、我们、他们，正是 git 判断「both modified」和「one side deleted it」的依据。
5. **删除也是一个可选项。** 「用我们的」在某个 stage 不存在时不是 `git checkout --ours`——那条命令会报 `does not have our version`。选了一个删除，就等于接受删除：删工作区文件并用 `git rm --cached` 清掉所有 stage。
6. **没有终端，就必须禁掉编辑器。** `merge --continue` 与 `rebase --continue` 都会打开提交信息编辑器。`GIT_EDITOR=true` 不是可选优化，没有它子进程会永远等一个不会来的输入，用户看到的是卡死。
7. **P1 不做内嵌编辑器。** 语法高亮、按 hunk 选边、撤销，少一半都不如直接让用户用他已经信任的编辑器。「标记已解决」是这座桥：外面怎么改都行，回来点一下只做 `git add`。

## 逐行追溯是怎么做的

1. **追溯的是提交，不是工作区。** `blame_file` 从 `newest_commit`（默认 HEAD）出发走历史，行号与那份 tree 里的文件严格对应。工作区那份会被 libgit2 标成 oid 全零的「未提交」行，除了噪音没有任何信息量，所以面板标题直接写明描述的是哪个版本。
2. **返回 hunk，不是行。** 一段连续、同属一个提交的行共用一个作者、时间和标题；逐行复制这些字符串会把 5000 行的文件撑成兆级 IPC payload。
3. **行文本从目标提交的 blob 里读。** 用工作区文件补文本会在「切换过版本」时悄悄错位；CRLF 只剥行尾 `\r`，末尾换行不多算一行——行号差一位，后面所有归属就全错。
4. **超限就降级。** 二进制、超过 4 MB、超过 20000 行都不硬渲染，直接给提示与统计。

## 交互式变基是怎么做的

这是全项目唯一一条「交给 git 一个列表」的写路径，也是最容易被 Windows 路径搞死的地方：

1. **不用脚本当编辑器。** `rebase -i` 的 todo 只能经 `GIT_SEQUENCE_EDITOR` 交进去，改信息只能经 `GIT_EDITOR`，两者都是 git 拉起的子进程。脚本方案要穿过 git 与系统两层引号，还要假设存在一个我们能控制的 shell——在用户的 Windows 上不成立。改让**同一个可执行文件重新进入**：`--gitfrost-seq` 覆盖 todo，`--gitfrost-msg` 改写信息文件；生产环境分发给自身 exe，测试用单独的 `gitfrost-edit` bin。
2. **NUL 分隔的替换表。** reword 的新信息写成 `(原文, 新文)` 对，用提交信息里唯一不可能出现的字节 NUL 分隔，多行文本零转义；helper 用掉一对就把剩下的写回，两条完全相同的提交信息也能按顺序各取各的。
3. **squash 的合并信息不碰。** git 为 squash 打开的编辑器内容是多条信息的拼接，匹配不上任何一条原文，helper 就不动文件，git 保留自己的合并结果——正是想要的。
4. **执行前重算区间。** 对话框里的列表只是快照；steps 必须覆盖整个区间，漏一条就是 `outOfDate`，而不是「当作删除」。把缺失当成 drop，会让另一个窗口刚创建的提交被静默丢掉。
5. **drop 是显式动作，全 drop 直接拒绝。** 全部删除不是变基，是把分支重置到目标，这种破坏性操作不该由这张表完成。
6. **`--no-autosquash`。** 仓库里配了 `rebase.autosquash = true` 也不能偷偷改用户排好的顺序。

## 历史分页为什么快

翻页最容易被写成 O(offset)，而这里的真实成本比 O(offset) 更糟：

1. **libgit2 只要带排序就会先把整段历史走一遍。** `git_revwalk_sorting` 对任何非 `GIT_SORT_NONE` 的模式都把 `walk->limited` 置 1，`prepare_walk` 于是调用 `limit_list`，在吐出第一行之前遍历全部可达提交（`revwalk.c`）。也就是说**每次请求的固定成本是整段历史**，与你要第几页无关——2 万提交的仓库实测约 115 ms/请求。
2. **所以缓存的是"走查结果"，不是"这一页"。** 每行保留 oid、父提交和 lane / 颜色 / 边，外加一个 lane 快照；快照只是几条"这条 lane 在等谁"的字符串，不是每行一条。窗口落在已缓存前缀内时，后端一次 git 调用都不做，只把窗口里那几百行读出来取标题与作者——同一窗口实测 150 ms → 6 ms。
3. **追加页靠预取摊掉预走。** 既然每次 revwalk 都要付这笔固定成本，就顺手多走 600 行存进缓存：4 次翻页只付 1 次预走。2 万提交滚动 100 页实测 12.3 s → 4.0 s（均值 122.6 → 40.0 ms/页，其中四分之三的页是 6–12 ms）。
4. **快照要"恢复"，不能"重放"。** 快照代表的是前缀**之后**的状态，顺手把前缀行再 push 一遍会让 lane 状态推进两次，凭空多出一条没人用的 lane 把图宽度撑大——表现为最大 lane 数 2 而不是 1，测试正是这样抓到的。
5. **commit-graph 只在冷读时有用。** 生成单文件提交图后 libgit2 自己就会用它跳过解压（`git_commit_list_parse` 先查图再回退到对象库），首个冷请求实测 156 → 146 ms；对象缓存热起来后二者一致。把翻页从 O(历史) 变成 O(1) 的是布局缓存，不是提交图。另外：libgit2 只认 `<objects>/info/commit-graph`，`git gc` 写的链式布局（`info/commit-graphs/commit-graph-chain`）它读不到，仓库面板会区分这两种情况并给出一键生成。
6. **失效只认 HEAD。** 行的几何只取决于从 HEAD 可达的提交，所以新增 tag、移动远端跟踪分支都不失效（徽标每次请求重算）；HEAD 变了（提交、切分支、变基）才整体丢弃。`git replace` / grafts 这类"HEAD 不变但历史变了"的改写由逐行 oid 比对兜住：对不上就整段重走。

## 环境要求

| 依赖 | 要求 | 备注 |
|---|---|---|
| Rust | ≥ 1.90 | edition 2024；需 MSVC 工具链（Windows） |
| Node.js | ^20.19 或 ≥ 22.12 | Vite 8 的下限 |
| git | ≥ 2.30 | 写操作依赖它，不捆绑二进制 |
| WebView2 | 任一版本 | Windows 10/11 一般已预装 |

## 快速开始

```bash
npm install
npm run tauri dev      # 开发模式，带热重载
npm run tauri build    # 产出可安装的桌面程序
```

首次 `tauri dev` 要编译整个 Rust 依赖树（含 libgit2 的 C 源码），Windows 上通常需要几分钟到十几分钟，之后是增量编译。

只调 UI 时可以 `npm run dev`，浏览器打开 `http://localhost:1420` —— 页面能渲染，但 IPC 命令会提示非 Tauri 环境。

## 常见问题

| 现象 | 原因 | 处理 |
|---|---|---|
| `'tauri' 不是内部或外部命令` | `node_modules` 没装完 | 重新 `npm install`，确认 `node_modules/.bin/tauri.cmd` 存在 |
| `Class extends value undefined` | npm 自带依赖树损坏（`minipass-flush` 继承了 7.x 的 `minipass`） | 用管理员权限重装 Node，或改用另一份健康的 npm 执行 `install` |
| 端口 1420 被占用 | 上次 dev 进程残留 | 关掉旧进程，或改 `vite.config.ts` 的端口 |
| 编译长时间卡在 libgit2 且 CPU 占用为 0 | 上次中断编译留下孤立的 `cl.exe`，占住构建锁 | 结束 `cl` / `cargo` / `rustc`，删掉 `target/debug/build/libgit2-sys*` 后重试 |
| 打包报缺 `esbuild` | Vite 8 把它声明为可选 peer，运行时却真的会 import | 保持 `esbuild` 在 devDependencies 里，别删 |

## 代码规范

- **命名分界**：Rust 内部符号走官方风格（`snake_case` / `CamelCase`），**跨 IPC 一律 camelCase**（`#[serde(rename_all = "camelCase")]`），前端 TS 全驼峰。规范落在跨语言契约上，不跟编译器较劲。
- **错误信封**：所有命令返回 `IpcResult<T>`，失败带 `code` / `message` / `hint`。前端只按 `code` 分支，**禁止解析 message 文案**；展示文案由 `errors.<code>.message` / `.hint` 提供，后端 `message` 仅作技术细节。
- **文案与注释**：源码注释与 Rust 侧 `IpcError` 文案统一英文；所有界面文案进 `src/i18n/locales/{zh-CN,en-US}.json`（扁平点号 key），组件内只写 `t("key")`，禁止硬编码字符串。新增 key 必须同时补两面语言包 —— `en-US` 有 `satisfies Record<MessageKey, string>` 做编译期完整性校验。
- **CLI 解析**：一律 `git -c core.quotepath=false <sub> --porcelain -z`，用 NUL 分隔规避中文 / 空格 / emoji 路径的转义问题。
- **路径**：Rust 内部全程 `PathBuf` / `OsStr` 透传，不中途转 `String`。
- **换行**：`.gitattributes` 已固定源码 LF、`*.bat` / `*.ps1` 保持 CRLF；仓库内不介入 `core.autocrlf`。

## 版本约束备忘

- **git2 0.21 是破坏性升级**（相对 0.20）：`Reference::name()` / `Reference::shorthand()`、`Remote::url()`、`Commit::summary()`、`StatusEntry::path()`、`Tag::name()` / `message()` 全部改成返回 `Result`；`StringArray::iter()` 的 Item 是 `Result<Option<&str>>`（`flatten()` 只剥一层）。网上多数示例还停在 0.20 写法，照抄编译不过。
- **gix（gitoxide）不作为主引擎**：`push`、commit 级 `merge`、`rebase`、`reset` 均未实现，仅保留引擎 trait 以便后续把 `revwalk` / `blame` / `status` 切过去。

## 路线图

| 阶段 | 内容 |
|---|---|
| **P0 可用** | 仓库打开 ✅ · 分支侧栏 ✅ · commit 图 ✅ · diff 查看 ✅ · 暂存 ✅ · 提交 ✅ · fetch/pull/push ✅ · 设置页 ✅ |
| **P1 对标 Fork** | clone ✅ · stash ✅ · tag ✅ · merge ✅ · rebase ✅ · cherry-pick ✅ · 三方冲突解决器 ✅ · blame ✅ · 交互式 rebase ✅ · commit-graph 加速 ✅ · 多仓库 tab · GitHub / GitLab 集成 |
| **P2 打磨** | gix 只读后端 · 图片 diff · 主题与键位 · 自动更新 · 三端安装包 |

## 版本与发布

版本号写在三处且必须一致：`Cargo.toml` 的 `workspace.package.version`、`package.json` 的 `version`、`src-tauri/tauri.conf.json` 的 `version`。

| 版本 | 含义 |
|---|---|
| 0.1.x | **P0 阶段内递增**（v0.1.4 = 变更列表与 diff 暂存） |
| 0.2.0 | P0 完成，可替代日常提交循环 |
| 0.2.x | **P1 阶段内递增**（v0.2.1 = 克隆 · 暂存 · 标签；v0.2.2 = 合并 · 变基 · 拣选 · 冲突解决；v0.2.3 = 逐行追溯 · 交互式变基；v0.2.4 = 历史分页加速 · commit-graph，当前） |
| 0.3.0 | P1 完成，功能面对标 Fork 主体 |
| 1.0.0 | P2 完成，三端安装包齐备、可对外分发 |

阶段内每完成一项功能递增 patch（v0.1.1、v0.1.2…），进入下一阶段时递增 minor 并把 patch 归零。

打 tag 前确认三件事：`cargo check` 零警告、`cargo test` 全绿、`ChangeLog.txt` 已记下本次改动。

```bash
git tag -a v0.1.0 -F tag-message.txt    # 注解 tag，message 写本版主要内容与已知限制
git push origin main --follow-tags
```

用**注解 tag 而非轻量 tag**：`git describe` 依赖它，GitHub Releases 也能直接取到 message。

## 文档

变更记录见 `ChangeLog.txt`，逐版本记录已完成的功能与已知限制。

## 许可证

MIT，见 `Cargo.toml` 的 `license` 字段。
