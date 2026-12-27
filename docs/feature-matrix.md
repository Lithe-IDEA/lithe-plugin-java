# 功能验证矩阵

## 启动时同步运行与导航操作（[Lithe #2484](https://github.com/1lck/Lithe-IDEA/issues/2484)）

| 能力 | macOS | Windows | Linux | 证据 |
| --- | --- | --- | --- | --- |
| SDK 写出初始化应答后，运行、导航分别查询一次工作区。列表失败各记一次降级，后续工作区和语言服务器通知继续触发同步 | arm64 后端会话测试通过 | 待验证 | 待验证 | `backend/src/lib.rs`、`backend/src/run.rs`、`backend/src/navigation.rs`、`backend/tests/session.rs` |

运行和导航各自串行读取工作区并更新注册。测试宿主不发就绪通知，直接拒绝首次查询，核对 `run.contexts_unavailable` 和 `nav.contexts_unavailable`。该测试覆盖 SDK 会话，不涉及真实 JDT 工程。

## Windows 启动类路径

| 能力 | macOS | Windows | Linux | 证据 |
| --- | --- | --- | --- | --- |
| 主类和单测启动时，过长或含非 ASCII 字符的 Windows 类路径通过宿主临时清单 JAR 传递，保留模块路径与程序参数 | arm64 领域测试通过，原生直接启动 | 待 CI 验证 | 直接启动 | `crates/java-domain/src/execution/classpath_jar.rs`、`backend/src/run.rs`、`scripts/run/actions.mjs` |

原生截图测试固定到桌面 `7c83e52e7`，其 Core `ac2f5855` 与插件清单的契约一致。语言页用于检查预览，未指定页面的项目结构操作从插件设置打开。macOS arm64 用中英文、明暗主题及 4 种项目结构验证，产物在 `.artifacts/compiler/visual/`，不入库。

## Java 编辑器的语言服务操作

| 能力 | macOS | Windows | Linux | 证据 |
| --- | --- | --- | --- | --- |
| 接受补全并自动导包、诊断快速修复、整理导入、生成访问器、提取方法 | arm64 verified（Viva 无头） | implemented / pending | implemented / pending | `node scripts/compiler/test-editor-actions.mjs <package> <host>`；插件 4.4.1、JDT LS 1.61.0、JDK 25、含编辑动作改动的本地 Core 和桌面。真实请求、键盘和右键操作，检查同一缓冲区的连续编辑、调用点及截图。只覆盖 Eclipse 示例工程，不代表全部 JDT 客户端命令或交互式生成向导。 |

## 调试变量（[Lithe-IDEA #3045](https://github.com/1lck/Lithe-IDEA/pull/3045)）

| 能力 | macOS | Windows | Linux | 证据 |
| --- | --- | --- | --- | --- |
| 暂停栈帧中的对象数组、逻辑 List 下标一步 `setVariable`；保留 String[] 和基本类型直接写入 | arm64 verified（DAP） | implemented / pending | implemented / pending | `scripts/run/test-set-value.mjs`：JDT LS 1.61.0、java-debug 0.53.2、Temurin 25.0.5。真实 JVM 读回非顶帧变量、分页嵌套数组、装箱值、null、反斜杠和清空；右值抛异常与写入后抛异常均只执行一次。未验收桌面窗口。 |

## 传统工程项目结构与目录标记

| 能力 | macOS | Windows | Linux | 证据 |
| --- | --- | --- | --- | --- |
| 普通 Java 与传统 Java EE 工作区按模块展示源码根、输出目录与依赖（统一维护 JAR、JAR 库目录与类目录并显示 JDT 类路径状态）；支持源码/测试源码/资源/测试资源/排除目录标记及独立测试输出，确认保存后写回 `.vscode/settings.json` 并更新 JDT 类路径 | implemented / verified | implemented / pending | implemented / pending | `backend/src/library_settings.rs`、`backend/src/project_settings.rs`、`jdtls-extension/project-model/src/.../SourceFolderClasspath.java`、`ClassFolderClasspath.java`；单元测试及 macOS arm64 本机用 JDT LS 1.61.0 运行 `scripts/compiler/test-project-models.mjs`（`legacy-web` 场景）、`scripts/compiler/visual.mjs`（2026-11-19）；原作者另称在 Windows 隔离工程用 JDT LS 1.61.0 验证过，本仓 Windows/Linux CI 与实机待补 |
| IDEA 模块只读展示内容根、目录标记、继承后生产/测试输出、SDK 与类路径状态，并将类目录注入 JDT 容器支持导航与补全 | implemented / verified | implemented / pending | implemented / pending | `backend/src/project_model/idea.rs`、`backend/src/module_structure.rs`、`jdtls-extension/project-model/src/.../ClassFolderClasspath.java`；单元测试及 macOS arm64 本机运行 `scripts/compiler/test-project-models.mjs`（`idea` 场景，含双类目录跳转/补全及 JDT 阻断降级）与 `scripts/compiler/visual.mjs`（2026-11-19） |
| 工作区与 IDEA 项目结构投影经宿主 Core `ReadSourceSettings` 校验与 Viva 无头截图渲染（中英文、明暗主题） | implemented / verified | — | — | `scripts/compiler/visual.mjs`，截图见 `docs/assets/project-models/`（2026-11-19 macOS arm64） |

## 工具链分组与设置搜索关键词（本次改动）

| 能力 | macOS | Windows | Linux | 证据 |
| --- | --- | --- | --- | --- |
| `toolDefinitions` 升至版本 `1`：项目 `JDK`（`java`）标为 `category: "runtime"`、`audience: "user"`，服务运行环境 `JDK for JDT LS`（`jdtls-runtime`）标为 `category: "runtime"`、`audience: "plugin"`，在宿主工具链设置页归入“插件运行环境”折叠区 | implemented / verified | implemented / pending | implemented / pending | `io.github.lithe-idea.java-support/plugin.json`、`backend/tests/repository_pins.rs`（`the_language_service_jdk_is_separate_from_the_project_jdk`）、`scripts/verify-contract.py`（针对 Core `9dea6aa6eaaf830c3568b647aa7daae5018b9727`）及宿主 Viva 无头窗口渲染验证（2026-11-18 macOS arm64） |
| 声明 `settingRegions`（`language` 与 `compiler`）中英文设置搜索关键词，支持在设置侧栏检索 `jdtls`、`javac`、`字节码`、`类路径`、`Java 编译器` 等直达 Java 语言与编译器设置页 | implemented / verified | implemented / pending | implemented / pending | `io.github.lithe-idea.java-support/plugin.json`、`io.github.lithe-idea.java-support/l10n/zh-Hans.json`、`backend/tests/repository_pins.rs`（`manifest_and_zh_hans_declare_setting_regions`）、`scripts/verify-contract.py`（针对 Core `0b6da2725ded74de7c3b62b49d12c1947dc0a38a`）及宿主 Viva 无头搜索定位验证（2026-11-18 macOS arm64） |
| 声明 `requires.ui: 0` 与 `ui.contribute` 权限，为 `language` 与 `compiler` 两个 `settingRegions` 提供 `settings.view` 实时画布预览（Java 语言页 4 张配置随草稿与界面语言联动卡片；Java 编译器页 3 层配置覆盖顺序图，响应窗口宽度 `width` 与 `resize`） | implemented / verified | implemented / pending | implemented / pending | `io.github.lithe-idea.java-support/plugin.json`、`backend/src/settings_view.rs`、`backend/tests/repository_pins.rs`、`scripts/verify-contract.py`（Core `0b6da2725ded74de7c3b62b49d12c1947dc0a38a`）、`e2e/host/desktop/internal/settingswindow/plugin_native_source_test.go` 与 `scripts/compiler/visual.mjs` 经 Core `ApplyPluginViewResult` 与 Viva 无头深浅色中英文截图验证（2026-11-19 macOS arm64） |

## Windows 固定盘符 JDK 发现（本次改动）

| 能力 | macOS | Windows | Linux | 证据 |
| --- | --- | --- | --- | --- |
| 后端注册 `toolchainProviders` 版本 `0` 的 `installs` 提供方，在 Windows 枚举固定盘符并扫描各盘 `Program Files` 下的 Java、Eclipse Adoptium、Microsoft、Zulu、Amazon Corretto、BellSoft 安装根；只读取 `release` 元数据，按工具定义探针规则规范化 `1.8.x` 等版本，返回有界安装清单与扫描根 watch 路径，且不执行被发现的 Java 程序 | — | implemented / pending | — | `backend/src/toolchain_provider.rs`、`backend/tests/session.rs`、`backend/tests/repository_pins.rs`、`scripts/verify-contract.py`（Core `a1a792a5a3b2284720d3209b7a9c93394c365c18`）；Windows 单元测试由 CI 覆盖，真实桌面端发现流程待 Windows 验收 |

## 新建工程的项目 JDK

执行 `node scripts/package/test-host-project-jdks.mjs <宿主检出> --generators-only` 可单独验证 Java、Spring Boot 和 JavaFX 的 JDK 选择，以及 JavaFX 的依赖和模块声明，无需下载 JDK 归档。

| 能力 | macOS | Windows | Linux | 证据 |
| --- | --- | --- | --- | --- |
| Java、Spring Boot 和 JavaFX 生成计划将所选 JDK 绑定到新项目 | ARM64 宿主生成计划验证，完整验收待做 | implemented / pending | implemented / pending | `TestProjectJDKsForGenerators` 同时提供 JDK 17 和 21，核对生成计划仅绑定用户选择的安装目录 |
| JavaFX FXML 界面、控制器和可选依赖 | ARM64、JDK 17 实测 | implemented / pending | implemented / pending | `TestProjectJDKsJavaFX` 覆盖包路径、入口、构建配置和模块声明。Maven 与 Gradle 8.14.3 的两种 DSL 实测空选、ControlsFX 和 Ikonli、单选 TilesFX、全选共 12 个构建 |
| JPMS 主类启动 | ARM64 实测 | implemented / pending | implemented / pending | `scripts/run/actions.mjs --modular` 通过 JDT 在行号栏和保存的配置两个入口运行具名模块，核对调试参数 |

## 项目 JDK 按需下载

| 能力 | macOS | Windows | Linux | 证据 |
| --- | --- | --- | --- | --- |
| 项目 JDK 8 / 11 / 17 / 21 / 25：Temurin、Microsoft Build of OpenJDK、Zulu 按平台安装并切换，同版本不同发行版可并存，与服务 JDK 25 隔离 | ARM64 verified（9 个真实安装）；x64 pending | x64、ARM64 pending（ARM64 仅 Microsoft 11 / 17 / 21 / 25） | x64、ARM64 pending | `backend/tests/repository_pins.rs`、`scripts/package/test-host-project-jdks.mjs`；[验证范围和输入](managed-runtimes.md#项目-jdk) |

## 自动准备语言服务环境

| 能力 | macOS | Windows | Linux | 证据 |
| --- | --- | --- | --- | --- |
| Java 设置分别选择项目 JDK 和 JDT LS 的 JDK 25，跳转至项目 JDK 下载列表，说明 JDT LS 托管下载，显示上次启动检查版本并按需检查本机目录；macOS 还查找用户应用数据目录下固定深度的 `tools/jdtls` | implemented / Viva 无头验证，原生待验 | implemented / pending | implemented / pending | `backend/tests/session.rs`、`backend/tests/repository_pins.rs`、`backend/src/settings_view.rs`；macOS arm64，宿主 `dd7f7dd7`、Core `cef82e3d`，使用模拟安装和真实清单下载计划点开两组选项及工具链下载页，未联网安装 |
| 完整 JDK 25 与固定 JDT LS 分别声明，已有依赖复用，只下载缺失部分 | implemented / pending | implemented / pending | x64 verified；ARM64 pending | `managed_runtimes` 单元测试覆盖四种存在组合；真实宿主安装结果见 [运行环境说明](managed-runtimes.md) |
| JDT LS 精确 114 文件 + 当前平台模板校验，拒绝混装/残缺；完整 JDK 的版本、OS、CPU、java/javac 执行文件检查 | implemented / pending | implemented / pending | x64 verified；ARM64 pending | 六平台文件布局与 ELF / Mach-O / PE 头单测；Linux 用官方归档及真实 SDK hook |
| 服务 JDK 25 独立于项目 JDK；显式选择优先，再复用受管缓存，最后自动发现 | implemented / pending | implemented / pending | x64 verified；ARM64 pending | `backend/src/managed_runtimes.rs`、`repository_pins.rs`；真实 launch 只绑定 `jdtls-runtime` |
| 插件 ZIP 无 JDT LS/JDK；批准的 runtimes map 启动真实 JDT，包/运行环境保持只读 | implemented / pending | implemented / pending | x64 verified；ARM64 pending | `scripts/package/smoke-linux.mjs` 的完整快照与 initialize/shutdown；[Linux 验证](linux-packaging.md) |

2026-11-18：官方完整 JDK 六平台 URL / SHA-256 与归档根目录已核对；实际机器运行仅覆盖 Linux x64，不能用文件头单测或下载可用性宣称其他平台原生通过。Windows ARM64 的运行环境声明不代表已新增 ARM64 宿主或插件发布包。此前 3.0.0 的 macOS 外部 JDT LS 1.60.0 / JDK 21 验证属于旧行为；当前兼容性锁只接收 JDT LS 1.61.0 + 完整 JDK 25。

## Linux 安装包

| 能力 | Linux ARM64 | Linux x64 | 验证入口 |
| --- | --- | --- | --- |
| 构建与安装包 | 已实现；[原生验证结果](https://github.com/Lithe-IDEA/lithe-plugin-java/pull/15/checks) | 已实现；[原生验证结果](https://github.com/Lithe-IDEA/lithe-plugin-java/pull/15/checks) | `.github/workflows/ci.yml`、[资源说明](linux-packaging.md) |
| 真实工具/语言服务器流程 | [原生验证结果](https://github.com/Lithe-IDEA/lithe-plugin-java/pull/15/checks) | [原生验证结果](https://github.com/Lithe-IDEA/lithe-plugin-java/pull/15/checks) | `scripts/package/` 和现有集成测试 |

跨架构本地包检查通过不等于原生工作流验收。既有平台验证记录保持不变。

## 原生编译设置与本地 JAR

| 能力 | macOS | Windows | 证据 |
| --- | --- | --- | --- |
| 项目默认目标、按模块字节码、继承与显式保存 | implemented / pending | implemented / pending | `scripts/compiler/` 真实引擎回归，检查 class major 52/55；原生完整 UI 验收仍 pending |
| 原生 JAR 引用与编译运行 | implemented / pending | implemented / pending | `scripts/compiler/` 编译外部 JAR 并运行引用它的程序；配置与包的只读边界见 native-settings.md |

2026-11-15：本地 macOS 自动化已通过，不将脚本通过等同于所有交互场景验收。Windows 的实机结果另随 PR 补充。

## 旧式与跨 IDE 工程模型（3.0.1）

| 能力 | macOS | Windows | Linux | 证据 |
| --- | --- | --- | --- | --- |
| Eclipse WTP/MyEclipse 容器（Web App Libraries、EAR Libraries、Server Runtime、Java EE 库）与 `TOMCAT_HOME`/`CATALINA_HOME` 变量 | implemented / verified | implemented / pending | implemented / pending | `jdtls-extension/project-model`；macOS arm64 本机用固定的 JDT LS 1.61.0 跑 `scripts/compiler/test-project-models.mjs` 的 `eclipse-wtp` 场景 |
| 传统 Web（`WEB-INF/lib`）、EAR 库目录与 `MANIFEST.MF` Class-Path | implemented / verified | implemented / pending | implemented / pending | `backend/src/project_model/web.rs` 单元测试；`legacy-web` 场景 |
| IntelliJ IDEA 模块源码根、模块库、项目库（只读导入） | implemented / verified | implemented / pending | implemented / pending | `backend/src/project_model/idea.rs` 单元测试；`idea` 场景 |
| Servlet 容器：设置、环境变量、常见位置自动查找 | implemented / verified | implemented / pending | implemented / pending | `backend/src/project_model/servlet.rs` 单元测试，含 Windows 安装位置 |
| “Java 库”页的工程模型只读分组、源码文件夹与“保存识别结果” | implemented / verified | implemented / pending | implemented / pending | 后端投影与保存经 `test-project-models.mjs` 真实验证；`scripts/compiler/visual.mjs` 用宿主 Viva 无头窗口渲染三类工程的真实投影（中英、明暗），截图见 `docs/assets/project-models/` |

2026-11-17：macOS arm64 本机自动化通过（三类工程编译成功，关闭识别后均失败；插件包、JDT LS 安装与项目文件不变）。Windows、Linux 结果由 CI 与后续实机验证补充。


## 项目结构：模块、标签页与依赖（4.0.0）

| 能力 | macOS | Windows | Linux | 证据 |
| --- | --- | --- | --- | --- |
| 模块侧栏：Eclipse 工程可编辑，Maven/Gradle 模块只读（JDT 解析的类路径），按文件夹嵌套 | implemented / verified | implemented / pending | implemented / pending | `backend/src/module_structure.rs`、`backend/src/project_settings.rs`；`scripts/compiler/test-module-structure.mjs` |
| 源文件夹（测试标记）、输出文件夹、JRE 执行环境写回 `.classpath` | implemented / verified | implemented / pending | implemented / pending | 单元测试 `module_structure::tests`；`test-module-structure.mjs` 保存后 JDT 编译到新输出文件夹 |
| 依赖：JAR/ZIP、类文件夹、库容器、模块依赖，导出与仅测试，保留源码附件、注释和未显示条目 | implemented / verified | implemented / pending | implemented / pending | 同上；`test-live.mjs` 的 Eclipse 模式经依赖列表添加外部 JAR 并编译运行 |
| 项目结构页无头截图 | implemented / verified | — | — | `scripts/compiler/visual.mjs` 渲染真实投影（中英、明暗），截图见 `docs/assets/module-structure/` |

2026-11-17：macOS arm64 本机用 JDT LS 1.61.0 自动化通过。需要宿主声明 `sourceSettings` 1（[1lck/Lithe-IDEA#2087](https://github.com/1lck/Lithe-IDEA/pull/2087)）；原生文件选择器、Windows 与 Linux 结果由实机验收和 CI 补充。

## Eclipse WTP Web Facet 版本编辑

| 能力 | macOS | Windows | Linux | 证据 |
| --- | --- | --- | --- | --- |
| Java 项目结构中的 Web Facet 独立原生来源、按 jst.java 限定可选版本、版本读写与修改前 revision 校验；无法安全编辑的 Facet 文件只跳过该来源并上报一次降级 | implemented / verified | implemented / pending | implemented / pending | `backend/src/web_facet.rs` 单元测试；`scripts/compiler/test-module-structure.mjs` 用真实 JDT LS 1.61 覆盖读取、不合规文件、版本限制、保存，以及所有来源和字段 ID 符合 Core 规则；`scripts/compiler/visual.mjs` 在固定宿主上经 Core `ReadSourceSettings` 渲染 Web Facet 页，截图见 `docs/assets/module-structure/web-facet-*.png`。2026-11-18 macOS arm64 本机通过；Linux 由 CI 的同一脚本覆盖；Windows 与原生窗口点按待实机验收 |
| 编辑 WTP .component、IDEA .iml Web Facet、WTP 服务器配置 | not-implemented | not-implemented | not-implemented | 单文件安全修改，不覆盖其他 IDE 模型 |

## JSP / EL 语法着色

| 能力 | macOS | Windows | Linux | 证据 |
| --- | --- | --- | --- | --- |
| JSP/JSPF/Tag/Tagf 识别；在宿主 HTML 语法之上注入 JSP 指令、脚本片段、注释、EL 和标签库标签着色；注释与括号设置 | implemented / verified | implemented / verified | implemented / verified | `grammars/jsp.tmLanguage.json`；`scripts/grammar/host-jsp.mjs` 用宿主 TextMate 分词器（宿主 commit 见 `grammar-host.json`）逐项检查 24 处着色，2026-11-18 macOS arm64 本机与 CI Linux 通过。分词器与平台无关；原生编辑器窗口内的实际显示待实机验收 |
| JSP/EL 语义补全、诊断、页面断点 | not-implemented | not-implemented | not-implemented | JDT LS 仅为 Java 服务，未来需 JSP 专属语言服务 |

## 双向继承/实现跳转与左侧行首导航图标

| 能力 | macOS | Windows | Linux | 证据 |
| --- | --- | --- | --- | --- |
| 声明 `textDocument/codeLens`、`codeLens/resolve`、`textDocument/implementation`、`textDocument/definition`、`java/findLinks` 会话请求方法 | implemented / pending | implemented / pending | implemented / pending | `io.github.lithe-idea.java-support/plugin.json`、`backend/tests/repository_pins.rs` |
| 后端 `java.navigation.collect` / `java.navigation.invoke` 与三态 JDT 返回规范化：按宿主 `actionIcons` 协商渲染 `navigate-implemented`/`navigate-implementing`（绿 I）与 `navigate-overridden`/`navigate-overriding`（蓝 O），点击返回 `reveal.locations` | implemented / pending | implemented / pending | implemented / pending | `crates/java-domain/src/lsp/languages/java_navigation_syntax.rs`、`jdt_navigation.rs`、`backend/src/navigation.rs`、`backend/tests/session.rs`（`cargo clippy --workspace --all-targets` 与 `cargo test --workspace` 通过；真实 JDT LS 与原生桌面端联调待补） |

## 当前文件与单个函数/测试运行（本次改动）

| 能力 | macOS | Windows | 证据 |
| --- | --- | --- | --- |
| 保存 Application、主类搜索、模块重名校验、运行 JDK、VM 选项和空编辑器运行调试 | implemented / local | implemented / pending | `backend/src/run/application.rs`、`scripts/run/actions.mjs`、`scripts/compiler/test-project-models.mjs` |
| 主类、测试类及方法行号栏的运行和调试菜单跟随宿主启动语言，保留原始执行目标与重跑参数 | implemented / local | implemented / pending | `backend/src/lib.rs`、`backend/src/run.rs`，覆盖中文语言标签、英文和无语言回退 |
| 当前文件入口、单函数/测试 gutter、保存与 rerun 校验、相对路径安全 | implemented / pending | implemented / pending | `backend/src/run.rs`、`scripts/run/actions.mjs`、`docs/assets/current-file-runs/` |

2026-11-30，本地开发包在原生 Windows 11 Pro x64 完成真实工具 action 回归和 Viva 无头截图。宿主固定 `4191c1553486247026c767ccd52b5cd9e8f38115`，Core 固定 `d426f018065c950754140295e857bc71b870139f`。已覆盖 main/脚本、精确单测试、保存失败、陈旧文档、声明移除、rerun 和含中文空格路径；没有把组件或无头测试记作完整原生窗口验收。macOS 原生窗口及其他架构仍待 CI/实机验证。

JDT 语义识别当前文件中的 `main`、JUnit 类和方法，提供 Run/Debug 入口；混合 main/test 类的类级入口优先显示测试动作。 Linux 包的 ELF 可执行权限检查须在 Linux CI 验证。
